use super::*;
use crate::{
    btree::Tree,
    format::{BlockPtr, Node, TY_EXTENT},
    quota::{Limits, Membership, POINT_BYTES},
    volume::tree_id,
};
use std::collections::{BTreeMap, BTreeSet};

/// Independent oracle. Walk every saved tree, expand both stripes of
/// every block, and deduplicate by physical sector without using claims,
/// dead lists, birth sums or the production usage code.
fn blocks(p: &mut P, v: VolId, root: BlockPtr) -> BTreeSet<u64> {
    let mut pointers = Vec::new();
    Tree::open(tree_id(v.0).unwrap(), root)
        .walk(&mut p.cache, &mut p.store, &mut |ptr, node| {
            pointers.push(*ptr);
            if let Node::Leaf { items, .. } = node.unwrap() {
                for (k, b) in items {
                    if k.ty == TY_EXTENT {
                        pointers.push(crate::data::decode_extent(k.off, b).unwrap());
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    let mut out = BTreeSet::new();
    for ptr in pointers {
        for addr in copies(p, &ptr) {
            out.extend(addr..addr + u64::from(ptr.blocks));
        }
    }
    out
}
pub(super) fn oracle(p: &mut P, v: VolId) {
    let u = p.volume_usage(v, p.last_commit()).unwrap();
    let live = blocks(p, v, p.vol(v).unwrap().disk_root.unwrap());
    let saved: Vec<_> = p
        .history
        .catalogue
        .rows
        .iter()
        .filter(|((id, _), s)| *id == v.0 && s.drain.is_none())
        .map(|((_, n), s)| (*n, s.root, s.kind))
        .collect();
    let mut charged = BTreeSet::new();
    let mut holders = BTreeMap::<_, Vec<_>>::new();
    let mut unique = BTreeMap::new();
    let mut catalogue = 0;
    for (n, root, kind) in saved {
        unique.insert(n, 0);
        let manual = kind != SnapshotKind::Automatic;
        if manual {
            catalogue += POINT_BYTES;
        }
        for &a in blocks(p, v, root).difference(&live) {
            if manual {
                charged.insert(a);
            }
            holders.entry(a).or_default().push(n);
        }
    }
    for ids in holders.values() {
        if let [id] = ids.as_slice() {
            *unique.get_mut(id).unwrap() += PAGE;
        }
    }
    assert_eq!(u.live, live.len() as u64 * PAGE);
    assert_eq!(u.history, charged.len() as u64 * PAGE);
    assert_eq!(u.automatic, (holders.len() - charged.len()) as u64 * PAGE);
    assert_eq!(u.catalogue, catalogue);
    assert_eq!(u.unique, unique);
    let c = p.capacity(p.last_commit()).unwrap();
    assert_eq!(
        c.total,
        c.available + c.pending + c.overhead + c.live + c.history + c.automatic + c.draining
    );
    assert_eq!(p.overruns(), 0);
}

#[test]
fn younger_automatic_list_changes_charge_without_freeing_data() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[7; BLOCK], S).unwrap();
    let first = save(&mut p, v, 10);
    oracle(&mut p, v);
    let members = [v];
    let mut req = request(&members, 11, b"");
    req.kind = SnapshotKind::Automatic;
    req.bucket = 11;
    let a = p
        .create_snapshot_set(req, S, || Ok([111; 16]))
        .unwrap()
        .members[0];
    oracle(&mut p, v);
    p.write(v, f, 0, &[8; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    oracle(&mut p, v);
    let prior = p.volume_usage(v, p.last_commit()).unwrap();
    assert!(prior.history >= 3 * PAGE);
    p.remove_snapshot(first, 501, [181; 16], S).unwrap();
    deletion::drain(&mut p, 16);
    oracle(&mut p, v);
    let next = p.volume_usage(v, p.last_commit()).unwrap();
    assert_eq!(next.automatic, prior.history);
    assert_eq!(next.history, 0);
    assert_eq!(next.unique[&a.number], prior.history);
    let mut p = reopen(p);
    let limit = p.volume_usage(v, p.last_commit()).unwrap().live;
    p.set_limits(
        v,
        Limits {
            limit,
            ..Default::default()
        },
        S,
    )
    .unwrap();
    let n = p.last_commit();
    assert_eq!(p.write(v, f, 4 * PAGE, &[1; BLOCK], S), Err(Error::NoSpace));
    assert!(p.take_quota_refusal());
    assert_eq!(p.last_commit(), n);
    oracle(&mut p, v);
    assert_eq!(p.volume_usage(v, n).unwrap().automatic, next.automatic);
    clean(&mut p, "automatic");
}

#[test]
fn overwrite_sharing_dirty_clients_and_lower_limit() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[1; BLOCK], S).unwrap();
    save(&mut p, v, 10);
    let g = p.clone_file(v, f, ROOT_OBJ, b"g", ROOT, S).unwrap();
    oracle(&mut p, v);
    save(&mut p, v, 11);
    oracle(&mut p, v);
    let u = p.volume_usage(v, p.last_commit()).unwrap();
    let limit = u.charged();
    let limits = Limits {
        limit,
        warning: limit,
        reserve: 0,
    };
    assert!(p.set_limits(v, limits, S).unwrap().warning());
    assert_eq!(p.write(v, f, 0, &[2; BLOCK], S), Err(Error::NoSpace));
    assert_eq!(
        p.create_snapshot_set(request(&[v], 12, b""), S, || Ok([112; 16]))
            .err(),
        Some(Error::NoSpace)
    );
    assert_eq!(p.file_reference(v, g, 0).unwrap().unwrap().1, 2);
    oracle(&mut p, v);
    p.set_limits(
        v,
        Limits {
            limit: limit + 3 * PAGE,
            ..limits
        },
        S,
    )
    .unwrap();
    p.write(v, f, 0, &[2; BLOCK], S).unwrap();
    let old = p.last_commit();
    assert_eq!(p.volume_usage(v, old), Err(Error::Busy));
    assert_eq!(p.write(v, g, 0, &[3; BLOCK], S), Err(Error::NoSpace));
    p.commit(S).unwrap();
    assert_eq!(p.volume_usage(v, old), Err(Error::Busy));
    oracle(&mut p, v);
    assert!(p.set_limits(v, limits, S).unwrap().over_limit());
    let mut p = reopen(p);
    assert_eq!(p.limits(v), Ok(limits));
    p.set_size(v, g, 0, S).unwrap();
    p.unlink(v, ROOT_OBJ, b"g", S).unwrap();
    p.commit(S).unwrap();
    oracle(&mut p, v);
    clean(&mut p, "lowered");
}

#[test]
fn ownership_is_incremental_and_covers_saved_inodes() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let (s, g) = add(&mut p, 2, VolumeKind::Service);
    p.set_owner(s, g, 1301, 1301, S).unwrap();
    assert!(!p.owns_uid(1301).unwrap());
    p.set_owner(v, f, 1301, 1301, S).unwrap();
    assert!(p.owns_uid(1301).unwrap());
    let point = save(&mut p, v, 10);
    p.set_owner(v, f, 1302, 1302, S).unwrap();
    assert!(p.owns_uid(1301).unwrap() && p.owns_uid(1302).unwrap());
    p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
    assert!(!p.owns_uid(1302).unwrap());
    p.commit(S).unwrap();
    let mut p = reopen(p);
    assert!(p.owns_uid(1301).unwrap());
    p.remove_snapshot(point, 501, [185; 16], S).unwrap();
    deletion::drain(&mut p, 16);
    assert!(!p.owns_uid(1301).unwrap());
}

#[test]
fn reject_overcommit_and_noncanonical_holders() {
    let mut p = fresh();
    let (v, _) = add(&mut p, 1, VolumeKind::File);
    let (w, _) = add(&mut p, 2, VolumeKind::File);
    p.commit(S).unwrap();
    let n = p.last_commit();
    let mut l = Limits {
        limit: PAGE,
        warning: 0,
        reserve: 2 * PAGE,
    };
    assert_eq!(p.set_limits(v, l, S), Err(Error::Invalid));
    l.limit = 0;
    l.reserve = MIN_POOL_BYTES;
    assert_eq!(p.set_limits(v, l, S), Err(Error::NoSpace));
    assert_eq!(p.last_commit(), n);
    l.reserve = MIN_POOL_BYTES / 2;
    p.set_limits(v, l, S).unwrap();
    assert_eq!(p.set_limits(w, l, S), Err(Error::NoSpace));
    let mut p = reopen(p);
    assert!(p.capacity(p.last_commit()).unwrap().guarantees > 0);
    for r in [&[(1, 3), (3, 7)], &[(1, 3), (4, 7)], &[(1, 3), (9, 8)]] {
        assert!(Membership::new(r).is_err());
    }
    let gap = Membership::new(&[(1, 3), (5, 7)]).unwrap();
    assert!(gap.contains(3) && !gap.contains(4) && gap.contains(5));
}

#[test]
fn reservations_compete_for_the_same_last_block() {
    use crate::allocator::{Need, Purpose};
    let mut p = fresh();
    let a = p.store.space_mut();
    // No DATA chunks exist on this fresh pool. A protected DUP writer
    // needs whole pairs of places after all SINGLE reservations land.
    let mut floor = a.margin() + a.system_blocks();
    if crate::format::STAGE6 {
        let cb = a.chunks().chunk_blocks();
        let dup = a.margin() + a.system_blocks().div_ceil(2);
        floor = floor.max(2 * cb * dup.div_ceil(cb));
    }
    let max = a.room().0.unwrap().data - floor;
    let last = Need {
        meta: 0,
        data: 1,
        dup: 0,
    };
    a.reserve(
        Need {
            meta: 0,
            data: max - 1,
            dup: 0,
        },
        Purpose::Normal,
    )
    .unwrap();
    assert!(a.fits_normal(last));
    a.reserve(last, Purpose::Normal).unwrap();
    let before = a.reserved();
    assert_eq!(a.reserve(last, Purpose::Normal), Err(Error::NoSpace));
    assert_eq!(a.reserved(), before);
    assert!(a.reserve_for(last, Purpose::Normal, 0, true).is_ok());
}

#[test]
fn capped_clone_stays_invisible_on_refusal() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[7; BLOCK], S).unwrap();
    save(&mut p, v, 10);
    let limit = p.volume_usage(v, p.last_commit()).unwrap().charged();
    p.set_limits(
        v,
        Limits {
            limit,
            ..Default::default()
        },
        S,
    )
    .unwrap();
    assert_eq!(
        p.clone_file(v, f, ROOT_OBJ, b"copy", ROOT, S),
        Err(Error::NoSpace)
    );
    assert!(p.take_quota_refusal());
    assert_eq!(p.lookup(v, ROOT_OBJ, b"copy"), Ok(None));
    assert_eq!(p.file_reference(v, f, 0).unwrap().unwrap().1, 1);
    oracle(&mut p, v);
    let mut p = reopen(p);
    clean(&mut p, "cap refused clone");
}

/// Full media including data and tiny inode pressure. Run in release with
/// --ignored. Physical capacity comes from the real allocator on SimDisk.
#[test]
#[ignore = "fills 128 and 256 MiB fragmented pools"]
fn full_pool_recovery() {
    use crate::tests::space::{WINDOW as BIG_BYTES, commit, fill};
    use std::time::Instant;
    for mib in [128u64, 256] {
        let mut p = Pool::format(SimDisk::new(mib << 20), &opts(0)).unwrap();
        let mut t = S;
        let (v, huge) = add(&mut p, 1, VolumeKind::File);
        let (h, live) = add(&mut p, 2, VolumeKind::File);
        let service = p
            .create_volume("service/accountd", [3; 16], VolumeKind::Service, ROOT, t)
            .unwrap();
        let passwd = p
            .create(service, ROOT_OBJ, b"passwd", ObjKind::File, ROOT, t)
            .unwrap();
        let probe = p
            .create(v, ROOT_OBJ, b"probe", ObjKind::File, ROOT, t)
            .unwrap();
        let pages = p.usage().margin_blocks + 32;
        deletion::sparse(&mut p, v, huge, 0, pages);
        for n in 10..42 {
            save(&mut p, h, n);
        }
        p.write(h, live, 0, b"later", t).unwrap();
        for i in 0..192 {
            p.create(
                v,
                ROOT_OBJ,
                format!("empty{i}").as_bytes(),
                ObjKind::File,
                ROOT,
                t,
            )
            .unwrap();
            if i % 16 == 15 {
                commit(&mut p, &mut t);
            }
        }
        let full = fill(&mut p, v, "fill", BIG_BYTES, 8, &mut t);
        for (i, (name, _, _)) in full.iter().step_by(9).enumerate() {
            p.unlink(v, ROOT_OBJ, name, t).unwrap();
            if i % 4 == 3 {
                commit(&mut p, &mut t);
            }
        }
        for _ in 0..68 {
            commit(&mut p, &mut t);
        }
        let refill = fill(&mut p, v, "again", BIG_BYTES, 8, &mut t);
        let tiny = fill(&mut p, v, "tiny", 0, 16, &mut t);
        assert!(p.write(v, probe, 0, &[5; BLOCK], t).is_err());
        // Use the real, fragmented reserve ceiling. A failed interactive
        // restore cannot drop the oldest point, trim the keep, or publish
        // even its preparatory record to make room.
        {
            let history = p.snapshots(h).unwrap();
            let first = history.first().unwrap().id;
            let reader = p.open_snapshot(first).unwrap();
            let q = super::recovery::job(&p, h, reader, live);
            let before = p.disk_mut().writes();
            let kept = p.kept_roots();
            assert_eq!(p.restore(&q), Err(Error::NoSpace));
            assert_eq!(p.disk_mut().writes(), before);
            assert_eq!(p.kept_roots(), kept);
            assert_eq!(p.snapshots(h).unwrap().len(), 32);
            assert_eq!(p.recovery_result(q.op, q.uid, q.scope).unwrap(), None);
            let mut out = [0; 5];
            assert_eq!(p.read(h, live, 0, &mut out), Ok(5));
            assert_eq!(&out, b"later");
        }
        // Ordinary root, including root with a service inode, gets no bypass.
        assert_eq!(
            p.write(service, passwd, 0, &[4; BLOCK], t),
            Err(Error::NoSpace)
        );
        assert!(p.storage_scope(Some(v)).is_err());
        p.storage_scope(Some(service)).unwrap();
        p.write(service, passwd, 0, &[4; BLOCK], t).unwrap();
        p.storage_scope(None).unwrap();
        commit(&mut p, &mut t);
        let mut p = reopen(p);
        let mut read = [0; BLOCK];
        assert_eq!(p.read(service, passwd, 0, &mut read), Ok(BLOCK));
        assert_eq!(read, [4; BLOCK]);
        let old = p.file_extents(service, passwd).unwrap()[0].1;
        let addresses = copies(&p, &old);
        p.set_size(service, passwd, 0, t).unwrap();
        commit(&mut p, &mut t);
        let retired = p.last_commit();
        // Compare physical bytes and the pending key to the recovery
        // horizon on every step, independently of private range progress.
        let protected = |p: &P| {
            let held = p.kept_roots().first().unwrap().commit < retired;
            assert_eq!(
                p.store.space().pending().contains_key(&(retired, old.addr)),
                held
            );
            for &a in &addresses {
                let at = a as usize * BLOCK;
                let expected = if held { 4 } else { 0 };
                assert!(
                    p.store.disk().image()[at..at + BLOCK]
                        .iter()
                        .all(|&b| b == expected),
                    "service block {a}, commit {}, protected {held}",
                    p.last_commit()
                );
            }
            held
        };
        assert!(protected(&p));
        let start = Instant::now();
        p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
        commit(&mut p, &mut t);
        assert!(p.has_background_work());
        let mut p = reopen(p);
        protected(&p);
        let mut batches = 0;
        let mut low = p.usage().free_blocks;
        let mut recovered = None;
        while p.has_background_work() || recovered.is_none() {
            if recovered.is_none() {
                match p.write(v, probe, 0, b"ok", t) {
                    Ok(_) => recovered = Some((batches, start.elapsed())),
                    Err(Error::NoSpace) => {}
                    Err(e) => panic!("{e:?}"),
                }
            }
            commit(&mut p, &mut t);
            protected(&p);
            batches += 1;
            low = low.min(p.usage().free_blocks);
            assert!(batches < pages * 3, "no progress at {batches}");
        }
        // A fast private drain can now finish before the service write
        // ages out. Require zeroes at the first eligible commit, with a
        // hard bound on the wait at ten seconds per commit.
        let drain_time = start.elapsed();
        let mut wait = 0;
        while protected(&p) {
            assert!(wait < crate::ring::RECENT_SLOTS);
            commit(&mut p, &mut t);
            wait += 1;
        }
        assert!(
            !p.store
                .space()
                .pending()
                .keys()
                .any(|&(_, a)| a == old.addr)
        );
        for a in addresses {
            let at = a as usize * BLOCK;
            assert!(
                p.store.disk().image()[at..at + BLOCK]
                    .iter()
                    .all(|&b| b == 0),
                "service bytes survived"
            );
        }
        std::println!(
            "pressure {mib}MiB large={} refill={} tiny={} pages={pages} low={low} batches={batches} first_write={recovered:?} drain={drain_time:?} extra_commits={wait} elapsed={:?}",
            full.len(),
            refill.len(),
            tiny.len() + 192,
            start.elapsed()
        );
        assert_eq!(p.overruns(), 0);
        clean(&mut p, "full pool");
    }
}

#[test]
fn sparse_projection_through_replacement_and_release() {
    fn checkpoint(mut p: P, v: VolId) -> P {
        let projected = {
            let mut view = p.trial();
            view.commit(S).unwrap();
            view.volume_usage(v, view.last_commit()).unwrap()
        };
        p.commit(S).unwrap();
        assert_eq!(p.volume_usage(v, p.last_commit()).unwrap(), projected);
        oracle(&mut p, v);
        let mut p = reopen(p);
        assert_eq!(p.volume_usage(v, p.last_commit()).unwrap(), projected);
        oracle(&mut p, v);
        p
    }
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let point = save(&mut p, v, 10);
    let before = p.volume_usage(v, p.last_commit()).unwrap().charged();
    let offset = 64 * PAGE;
    let limit = {
        let mut view = p.trial();
        view.write(v, f, offset, b"x", S).unwrap();
        view.commit(S).unwrap();
        view.volume_usage(v, view.last_commit()).unwrap().charged()
    };
    assert!(limit > before && limit < before + offset);
    p.set_limits(
        v,
        Limits {
            limit,
            ..Default::default()
        },
        S,
    )
    .unwrap();
    p.write(v, f, offset, b"x", S).unwrap();
    let reserved = p.store.space().reserved();
    assert_eq!(p.write(v, f, 0, b"y", S), Err(Error::NoSpace));
    assert_eq!(p.store.space().reserved(), reserved);
    let mut p = checkpoint(p, v);
    assert_eq!(p.volume_usage(v, p.last_commit()).unwrap().charged(), limit);
    let mut buf = [1];
    assert_eq!(p.read(v, f, 0, &mut buf), Ok(1));
    assert_eq!(buf, [0]);
    p.set_limits(
        v,
        Limits {
            limit: limit + 64 * PAGE,
            ..Default::default()
        },
        S,
    )
    .unwrap();
    let g = p.clone_file(v, f, ROOT_OBJ, b"g", ROOT, S).unwrap();
    let mut p = reopen(p);
    oracle(&mut p, v);
    p.write(v, f, offset, b"z", S).unwrap();
    let mut p = checkpoint(p, v);
    p.rename(v, ROOT_OBJ, b"g", ROOT_OBJ, b"a", S).unwrap();
    let mut p = checkpoint(p, v);
    assert_eq!(p.lookup(v, ROOT_OBJ, b"a"), Ok(Some(g)));
    assert_eq!(p.read(v, g, offset, &mut buf), Ok(1));
    assert_eq!(&buf, b"x");
    p.set_limits(
        v,
        Limits {
            limit: 1,
            ..Default::default()
        },
        S,
    )
    .unwrap();
    p.set_size(v, g, 0, S).unwrap();
    let mut p = checkpoint(p, v);
    p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
    let mut p = checkpoint(p, v);
    p.remove_snapshot(point, 501, [181; 16], S).unwrap();
    let mut p = reopen(p);
    deletion::drain(&mut p, 16);
    let mut p = reopen(p);
    oracle(&mut p, v);
    assert_eq!(p.volume_usage(v, p.last_commit()).unwrap().settling, 0);
    clean(&mut p, "settled");
}

#[test]
fn detached_and_settling_blocks_count_once_across_restart() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    deletion::sparse(&mut p, v, f, 0, 180);
    let point = save(&mut p, v, 10);
    let root = p.vol(v).unwrap().disk_root.unwrap();
    let original = blocks(&mut p, v, root);
    let limit = p.volume_usage(v, p.last_commit()).unwrap().charged();
    p.set_limits(
        v,
        Limits {
            limit,
            ..Default::default()
        },
        S,
    )
    .unwrap();
    p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
    p.commit(S).unwrap();
    assert!(p.has_background_work());
    for _ in 0..64 {
        p = reopen(p);
        let mut roots = vec![p.vol(v).unwrap().disk_root.unwrap()];
        roots.extend(p.history.records.ranges.values().map(|w| w.root));
        let mut live = BTreeSet::new();
        for root in roots {
            live.extend(blocks(&mut p, v, root));
        }
        let u = p.volume_usage(v, p.last_commit()).unwrap();
        assert_eq!(u.live, live.len() as u64 * PAGE);
        assert_eq!(u.history, original.difference(&live).count() as u64 * PAGE);
        if !p.has_background_work() {
            break;
        }
        p.commit(S).unwrap();
    }
    assert!(!p.has_background_work());
    oracle(&mut p, v);
    let root = p.vol(v).unwrap().disk_root.unwrap();
    let live = blocks(&mut p, v, root);
    p.remove_snapshot(point, 501, [181; 16], S).unwrap();
    assert!(p.has_background_work());
    // Stay within the keep so released addresses cannot be reused.
    for _ in 0..32 {
        p = reopen(p);
        let (used, pending) = allocated(&p);
        assert!(original.is_subset(&used));
        let remaining = original
            .difference(&live)
            .filter(|a| !pending.contains(a))
            .count() as u64
            * PAGE;
        let u = p.volume_usage(v, p.last_commit()).unwrap();
        assert_eq!(u.draining, remaining);
        assert_eq!(
            u.settling,
            remaining
                + if p.has_background_work() {
                    POINT_BYTES
                } else {
                    0
                }
        );
        if !p.has_background_work() {
            break;
        }
        p.commit(S).unwrap();
    }
    assert!(!p.has_background_work());
    oracle(&mut p, v);
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn duplicate_service_extents_are_independently_stored_charged_and_wiped() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::Service);
    let (normal, file) = add(&mut p, 2, VolumeKind::File);
    let bytes = [0x6a; BLOCK];
    p.write(v, f, 8 * PAGE, &bytes, S).unwrap();
    p.write(normal, file, 0, &bytes, S).unwrap();
    p.commit(S).unwrap();
    let mut p = reopen(p);
    let ptr = p.file_reference(v, f, 8 * PAGE).unwrap().unwrap().0;
    let physical = copies(&p, &ptr);
    assert_eq!(physical.len(), 2);
    assert_ne!(physical[0], physical[1]);
    let single = p.file_reference(normal, file, 0).unwrap().unwrap().0;
    assert_eq!(copies(&p, &single).len(), 1);
    for &at in &physical {
        let start = at as usize * BLOCK;
        assert_eq!(&p.store.disk().image()[start..start + BLOCK], bytes);
    }
    oracle(&mut p, v);
    oracle(&mut p, normal);
    p.set_size(v, f, 0, 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let mut p = reopen(p);
    for tick in 1..=90 {
        if !p
            .store
            .space()
            .pending()
            .keys()
            .any(|&(_, addr)| addr == ptr.addr)
        {
            break;
        }
        p.commit((2 + 10 * tick) * S).unwrap();
    }
    assert!(
        !p.store
            .space()
            .pending()
            .keys()
            .any(|&(_, addr)| addr == ptr.addr)
    );
    for at in physical {
        let start = at as usize * BLOCK;
        assert_eq!(&p.store.disk().image()[start..start + BLOCK], [0; BLOCK]);
    }
    clean(&mut p, "both service stripes retired");
}

/// Count physical blocks directly from each stripe and bitmap bit. This also
/// counts the second free position in a partially occupied DUP chunk.
#[cfg(feature = "stage6-fixtures")]
fn physical_capacity<D: Disk>(p: &mut Pool<D>) {
    let c = p.capacity(p.last_commit()).unwrap();
    let map = p.store.chunks();
    let cb = map.chunk_blocks();
    let (lo, hi) = map.data_region();
    let mut mapped = BTreeSet::new();
    let mut occupied = BTreeSet::new();
    let mut free_twins = 0;
    for chunk in map.iter() {
        let bits = p.store.space().bitmap(chunk.index).unwrap();
        for (copy, start) in chunk.stripes.into_iter().enumerate() {
            if start == 0 {
                assert_eq!(copy, 1);
                continue;
            }
            for off in 0..cb {
                let at = start + off;
                assert!((lo..hi).contains(&at) && mapped.insert(at));
                if bits[off as usize / 8] & (1 << (off % 8)) != 0 {
                    assert!(occupied.insert(at));
                } else if copy == 1 && chunk.kind == crate::chunks::ChunkKind::DataDup {
                    free_twins += 1;
                }
            }
        }
    }
    assert!(free_twins > 0);
    let bare = hi - lo - mapped.len() as u64;
    let holes = mapped.difference(&occupied).count() as u64;
    assert_eq!(c.available, (bare + holes) * PAGE);
    let reserved = (map.pool_blocks() - (hi - lo)) * PAGE;
    let used = occupied.len() as u64 * PAGE;
    assert_eq!(
        c.overhead,
        reserved + used - c.pending - c.live - c.history - c.automatic - c.draining
    );
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn retained_fault_uses_snapshot_generation_and_full_extent() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 6, VolumeKind::File);
    let offset = WINDOW as u64;
    p.write(v, f, offset, &vec![7; WINDOW], S).unwrap();
    let point = save(&mut p, v, 10);
    let stat = p.stat(v, f).unwrap();
    let ptr = p.file_reference(v, f, offset).unwrap().unwrap().0;
    assert_eq!(ptr.blocks, BIG);
    let at = copies(&p, &ptr)[0];
    p.write(v, f, offset, &vec![9; WINDOW], 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    assert_ne!(p.stat(v, f).unwrap().data_gen, stat.data_gen);
    p.disk_mut().corrupt(at * PAGE + WINDOW as u64 - 1, &[1]);
    let result = crate::health::diagnose(p.disk_mut());
    assert_eq!(result.state(), crate::health::State::Degraded);
    let report = result.report().unwrap();
    assert_eq!(report.replica_faults.len(), 1);
    let failed = report.replica_faults[0];
    assert_eq!(failed.pointer, ptr);
    assert_eq!(
        failed.file,
        Some(crate::FileRange {
            volume: [6; 16],
            object: f,
            owner: stat.uid,
            data_generation: stat.data_gen,
            offset,
            length: stat.size,
            snapshot: Some(point.number),
        })
    );
    let mut out = vec![0; WINDOW];
    assert_eq!(p.read(v, f, offset, &mut out).unwrap(), WINDOW);
    assert!(out.iter().all(|&b| b == 9));
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn mixed_protection_charges_actual_copies_across_clone_and_history() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[1; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    // Simulate a policy increase without converting the old single extent.
    let vol = p.vol_mut(v).unwrap();
    vol.room.copies = 2;
    vol.room.policy_generation += 1;
    vol.dirty = true;
    p.commit(S).unwrap();
    let mut p = reopen(p);
    oracle(&mut p, v);
    assert_eq!(
        p.clone_file(v, f, ROOT_OBJ, b"weak", ROOT, S),
        Err(Error::Invalid)
    );
    assert_eq!(p.lookup(v, ROOT_OBJ, b"weak").unwrap(), None);
    save(&mut p, v, 10);
    p.write(v, f, 0, &vec![3; WINDOW], S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    assert_eq!(ptr.blocks, BIG);
    assert_eq!(copies(&p, &ptr).len(), 2);
    p.clone_file(v, f, ROOT_OBJ, b"clone", ROOT, S).unwrap();
    oracle(&mut p, v);
    save(&mut p, v, 11);
    p.unlink(v, ROOT_OBJ, b"clone", S).unwrap();
    p.write(v, f, 0, &[2; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    let mut p = reopen(p);
    oracle(&mut p, v);
    let used = p.volume_usage(v, p.last_commit()).unwrap().charged();
    p.set_limits(
        v,
        Limits {
            limit: used + PAGE,
            ..Default::default()
        },
        S,
    )
    .unwrap();
    let before = p.last_commit();
    physical_capacity(&mut p);
    let prior = p.capacity(before).unwrap();
    // Exercise admission in the same isolated projection used by quota.
    // Dropping the projection must discard its data, bitmaps and pending set.
    {
        let mut trial = p.trial();
        trial
            .write(v, f, 2 * WINDOW as u64, &[4; BLOCK], S)
            .unwrap();
        trial.commit(S).unwrap();
        physical_capacity(&mut trial);
        assert!(trial.capacity(trial.last_commit()).unwrap().available < prior.available);
    }
    physical_capacity(&mut p);
    assert_eq!(p.capacity(before).unwrap(), prior);
    assert_eq!(
        p.write(v, f, 2 * WINDOW as u64, &[4; BLOCK], S),
        Err(Error::NoSpace)
    );
    assert_eq!(before, p.last_commit());
    oracle(&mut p, v);
    physical_capacity(&mut p);
    assert_eq!(p.capacity(before).unwrap(), prior);
    clean(&mut p, "mixed physical charge");
}
