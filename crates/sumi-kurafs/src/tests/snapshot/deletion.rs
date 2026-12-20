//! Ownership checks use expected file bytes and actual reads of every
//! surviving root. Never derive the expected holder from a list or cursor.
use super::*;
use crate::tests::{pool::commits, recovery::Window};
use crate::{
    btree::Tree,
    format::{
        BlockPtr, Key, TY_RETAINED,
        history::{DEAD_TREE, Retained},
    },
    ring::RECENT_SLOTS,
};
use std::collections::BTreeMap;

fn pending(p: &P, ptr: BlockPtr) -> Option<u64> {
    let mut keys = p
        .store
        .space()
        .pending()
        .keys()
        .filter_map(|&(n, a)| (a == ptr.addr).then_some(n));
    let first = keys.next();
    assert_eq!(keys.next(), None);
    first
}
fn owner(p: &mut P, v: VolId, ptr: BlockPtr) -> Option<(u64, u64)> {
    let mut seen = None;
    let key = Key {
        obj: ptr.birth,
        ty: TY_RETAINED,
        off: ptr.addr,
    };
    for (&(vol, id), s) in &p.history.catalogue.rows {
        if v.0 != vol || s.list.is_null() {
            continue;
        }
        if let Some(b) = Tree::open(DEAD_TREE, s.list)
            .get(&mut p.cache, &mut p.store, &key)
            .unwrap()
        {
            let e = Retained::decode(key, &b).unwrap();
            assert_eq!((e.owner, e.ptr), (s.guid, ptr));
            assert_eq!(seen.replace((id, e.retired)), None);
        }
    }
    seen
}
fn tick_to(p: &mut P, n: u64) {
    while p.last_commit() < n {
        p.commit(S).unwrap();
    }
    assert_eq!(p.last_commit(), n);
}
fn auto(p: &mut P, v: VolId, n: u8) -> SnapshotId {
    let members = [v];
    let mut req = request(&members, n, b"");
    req.kind = SnapshotKind::Automatic;
    req.bucket = n.into();
    p.create_snapshot_set(req, S, || Ok([n + 100; 16]))
        .unwrap()
        .members[0]
}
fn remove(p: &mut P, id: SnapshotId) -> Removal {
    p.remove_snapshot(id, 501, [180 + id.number as u8; 16], S)
        .unwrap()
}
pub(super) fn drain(p: &mut P, bound: usize) {
    for _ in 0..bound {
        if !p.has_background_work() {
            break;
        }
        p.commit(S).unwrap();
    }
    assert!(!p.has_background_work());
    assert_eq!(p.store.space().overruns(), 0);
}

#[test]
fn three_cuts_every_order_and_first_reallocation() {
    orders(false)
}
#[test]
fn three_cuts_with_a_live_clone() {
    orders(true)
}
fn orders(shared: bool) {
    for order in [
        [1, 0, 2],
        [0, 1, 2],
        [1, 2, 0],
        [0, 2, 1],
        [2, 1, 0],
        [2, 0, 1],
    ] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        let mut ids = Vec::new();
        let mut current = f;
        for (i, birth) in [10, 13, 16, 19].into_iter().enumerate() {
            tick_to(&mut p, birth - 1);
            if shared && i == 3 {
                p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
            }
            p.write(v, current, i as u64 * PAGE, &[birth as u8; BLOCK], S)
                .unwrap();
            tick_to(&mut p, birth);
            if i < 3 {
                if shared && birth == 16 {
                    current = p.clone_file(v, f, ROOT_OBJ, b"b", ROOT, S).unwrap();
                }
                tick_to(&mut p, birth + 1);
                ids.push(if i == 0 {
                    save(&mut p, v, 12)
                } else {
                    auto(&mut p, v, (birth + 2) as u8)
                });
            }
        }
        let extents: Vec<_> = p
            .file_extents(v, current)
            .unwrap()
            .into_iter()
            .map(|(_, ptr)| ptr)
            .collect();
        assert_eq!(
            extents.iter().map(|p| p.birth).collect::<Vec<_>>(),
            [10, 13, 16, 19]
        );
        let first = extents[0];
        let physical = copies(&p, &first)[0];
        if shared {
            assert_eq!(p.file_reference(v, current, 0), Ok(Some((first, 1))));
        }
        p.unlink(v, ROOT_OBJ, if shared { b"b" } else { b"a" }, S)
            .unwrap();
        tick_to(&mut p, 20);
        assert_eq!(owner(&mut p, v, first), Some((3, 20)));
        let mut live = [true; 3];
        let mut released = BTreeMap::new();
        released.insert(3, 20);
        for (step, which) in order.into_iter().enumerate() {
            if step == 2 && order == [1, 0, 2] {
                tick_to(&mut p, 28);
            }
            p.history.batch = Some(1);
            let start = remove(&mut p, ids[which]);
            live[which] = false;
            assert_eq!(p.open_snapshot(ids[which]).err(), Some(Error::NotFound));
            clean(&mut p, "tombstone");
            if shared {
                let reached = crate::tests::pool::verify_with_history(p.disk_mut());
                crate::tests::pool::allocation_matches(&p, &reached, "tombstone with shared data");
            }
            if which == 0 && start.finished.is_none() {
                let (list, _) = owner(&mut p, v, first).unwrap();
                let charge = p.retention(ids[(list - 1) as usize], first).unwrap();
                assert_eq!((charge.charged, charge.reserved), (0, PAGE));
            }
            let mut steps = 0;
            while p.has_background_work() {
                let n = p.commit(S).unwrap();
                steps += 1;
                assert!(steps <= 10);
                for (idx, &ptr) in extents.iter().enumerate() {
                    if let Some(at) = pending(&p, ptr) {
                        assert_eq!(*released.entry(idx).or_insert(n), at);
                    }
                }
                clean(&mut p, "single transfer");
            }
            assert_eq!(
                remove(&mut p, ids[which]),
                Removal {
                    finished: Some(p.last_commit()),
                    ..start
                }
            );
            let mut expect = [None; 4];
            for i in 0..3 {
                if live[i] {
                    let r = p.open_snapshot(ids[i]).unwrap();
                    let mut data = Vec::new();
                    for (j, expected) in expect.iter_mut().enumerate().take(i + 1) {
                        data.extend([10 + 3 * j as u8; BLOCK]);
                        *expected = Some((ids[i].number, 20));
                    }
                    saved(&mut p, &r, b"a", f, &data);
                    if shared && i == 2 {
                        saved(&mut p, &r, b"b", current, &data);
                    }
                }
            }
            for (j, &ptr) in extents.iter().enumerate() {
                assert_eq!(
                    owner(&mut p, v, ptr),
                    expect[j],
                    "{order:?} step {step}, birth {}",
                    ptr.birth
                );
                if let Some((list, retired)) = expect[j] {
                    let a = p.retention(ids[(list - 1) as usize], ptr).unwrap();
                    let charged = if j == 0 && live[0] { PAGE } else { 0 };
                    let holders: Vec<_> = (j..3).filter(|&i| live[i]).map(|i| ids[i]).collect();
                    assert_eq!(
                        a,
                        Retention {
                            bytes: PAGE,
                            charged,
                            reserved: 0,
                            unique_to: (holders.len() == 1).then_some(holders[0]),
                            retired
                        }
                    );
                }
                assert_eq!(pending(&p, ptr).is_some(), expect[j].is_none());
                if expect[j].is_none() && j < 3 && released[&j] >= start.started {
                    assert!(released[&j] > start.started);
                }
            }
            p = reopen(p);
        }
        let transfer = released[&0];
        if order == [1, 0, 2] {
            assert_eq!(transfer, 30);
        }
        // Time alone cannot override the recent ring.
        let mut t = 500 * S;
        p.commit(t).unwrap();
        assert_eq!(pending(&p, first), Some(transfer));
        while pending(&p, first).is_some() {
            assert!(allocated(&p).0.contains(&physical));
            assert!(p.last_commit() < transfer + 90);
            t += 40 * S;
            p.commit(t).unwrap();
        }
        let free = p.last_commit();
        assert!(free >= transfer + 63);
        assert!(!allocated(&p).0.contains(&physical));
        assert!(commits(&p).into_iter().all(|c| c >= transfer));
        let g = p
            .create(v, ROOT_OBJ, b"reuse", ObjKind::File, ROOT, t)
            .unwrap();
        let mut reused = None;
        for i in 0..16 {
            p.write(v, g, i * PAGE, &[85; BLOCK], t).unwrap();
            p.commit(t).unwrap();
            if p.file_extents(v, g)
                .unwrap()
                .iter()
                .any(|(_, ptr)| ptr.addr == first.addr && copies(&p, ptr)[0] == physical)
            {
                reused = Some(p.last_commit());
                break;
            }
        }
        let reused = reused.expect("allocator did not reuse the original block");
        std::println!(
            "shared={shared} order={order:?} logical={} physical={physical} birth=10 retained=20 pending={transfer} free={free} reuse={reused}",
            first.addr
        );
        clean(&mut reopen(p), "after reuse");
    }
}

#[test]
fn pins_holds_partial_sets_empty_lists_and_replays() {
    let mut p = fresh();
    let (a, _) = add(&mut p, 1, VolumeKind::File);
    let (b, _) = add(&mut p, 2, VolumeKind::File);
    let members = [a, b];
    let req = request(&members, 30, b"paired");
    let mut next = 60;
    let set = p
        .create_snapshot_set(req, S, || {
            next += 1;
            Ok([next; 16])
        })
        .unwrap();
    let (x, y) = (set.members[0], set.members[1]);
    let pin = p.open_snapshot(x).unwrap();
    let second = pin.clone();
    drop(pin);
    assert_eq!(p.remove_snapshot(x, 501, [90; 16], S), Err(Error::Busy));
    drop(second);
    let token = HoldToken {
        principal: 42,
        token: [100; 16],
    };
    p.set_snapshot_hold(x, token, true, S).unwrap();
    let mut p = reopen(p);
    assert_eq!(p.remove_snapshot(x, 501, [90; 16], S), Err(Error::Busy));
    p.set_snapshot_hold(x, token, false, S).unwrap();
    let result = p.remove_snapshot(x, 501, [90; 16], S).unwrap();
    assert_eq!(result.finished, Some(result.started));
    let mut p = reopen(p);
    assert_eq!(p.remove_snapshot(x, 501, [90; 16], S), Ok(result));
    assert_eq!(p.remove_snapshot(x, 502, [90; 16], S), Err(Error::Exists));
    assert_eq!(p.remove_snapshot(y, 501, [90; 16], S), Err(Error::Exists));
    assert_eq!(
        p.create_snapshot_set(req, S, || panic!()),
        Ok(SavedSet {
            publication: None,
            ..set.clone()
        })
    );
    assert_eq!(p.set_snapshot_hold(x, token, false, S), Ok(()));
    assert_eq!(p.open_snapshot(x).err(), Some(Error::NotFound));
    assert_eq!(p.snapshots(b).unwrap()[0].id, y);
    remove(&mut p, y);
    p.remove_volume(b).unwrap();
    p.commit(S).unwrap();
    let mut p = reopen(p);
    assert_eq!(
        p.create_snapshot_set(req, S, || panic!()),
        Ok(SavedSet {
            publication: None,
            ..set
        })
    );
    let id = p
        .create_snapshot_set(
            SnapshotRequest {
                kind: SnapshotKind::Protected,
                ..request(&[a], 44, b"sealed")
            },
            S,
            || Ok([55; 16]),
        )
        .unwrap()
        .members[0];
    assert_eq!(
        p.remove_snapshot(id, 501, [92; 16], S),
        Err(Error::ReadOnly)
    );
    clean(&mut p, "partial set");
}

pub(super) fn sparse(p: &mut P, v: VolId, f: ObjId, start: u64, pages: u64) {
    for i in 0..pages {
        p.write(v, f, start + i * 2 * PAGE, &[(i % 251 + 1) as u8; BLOCK], S)
            .unwrap();
        if i % 20 == 19 {
            p.commit(S).unwrap();
        }
    }
    p.commit(S).unwrap();
}

#[test]
fn sparse_split_both_boundaries_and_partial_big_regrowth() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let g = p.create(v, ROOT_OBJ, b"g", ObjKind::File, ROOT, S).unwrap();
    p.write(v, g, 0, &[99; BLOCK], S).unwrap();
    p.write(v, f, 0, &vec![73; WINDOW], S).unwrap();
    let far = 1 << 34;
    sparse(&mut p, v, f, far, 680);
    assert!(p.vol(v).unwrap().disk_root.unwrap().level >= 2);
    let saved_id = save(&mut p, v, 20);
    let snap = p.open_snapshot(saved_id).unwrap();
    let old = p.file_extents(v, f).unwrap();
    assert_eq!(old[0].1.blocks, BIG);
    let cut = PAGE + 37;
    p.set_size(v, f, cut, S).unwrap();
    assert_eq!(p.stat(v, f).unwrap().size, cut);
    assert_eq!(
        p.create_snapshot_set(request(&[v], 31, b""), S, || panic!()),
        Err(Error::Busy)
    );
    p.disk_mut().start_trace();
    let retired = p.commit(S).unwrap();
    let writes = p
        .disk_mut()
        .take_trace()
        .iter()
        .filter(|s| matches!(s, Step::Write { .. }))
        .count();
    assert!(writes < 100, "{writes}");
    assert!(p.has_background_work());
    assert_eq!(p.remove_volume(v), Err(Error::Exists));
    assert_eq!(
        p.remove_snapshot(saved_id, 501, [90; 16], S),
        Err(Error::Busy)
    );
    p.set_size(v, f, far + PAGE, S).unwrap();
    let mut buf = vec![7; WINDOW];
    assert_eq!(p.read(v, f, 0, &mut buf), Ok(WINDOW));
    assert!(buf[..cut as usize].iter().all(|&b| b == 73));
    assert!(buf[cut as usize..].iter().all(|&b| b == 0));
    assert_eq!(p.read(v, f, far, &mut buf), Ok(BLOCK));
    assert_eq!(&buf[..BLOCK], &[0; BLOCK]);
    assert_eq!(p.snapshot_read(&snap, f, far, &mut buf), Ok(WINDOW));
    assert_eq!(&buf[..BLOCK], &[1; BLOCK]);
    p.write(v, f, far, &[81; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    clean(&mut p, "regrowth");
    let mut p = reopen(p);
    assert_eq!(
        p.snapshot_read(&snap, f, far, &mut buf),
        Err(Error::NotFound)
    );
    p.rebuild_space().unwrap();
    drain(&mut p, 690);
    for (_, ptr) in old {
        assert_eq!(owner(&mut p, v, ptr), Some((1, retired)));
        assert_eq!(pending(&p, ptr), None);
    }
    for (obj, off, byte) in [(g, 0, 99), (f, far, 81)] {
        assert_eq!(p.read(v, obj, off, &mut buf[..BLOCK]), Ok(BLOCK));
        assert_eq!(&buf[..BLOCK], &[byte; BLOCK]);
    }
    let snap = p.open_snapshot(saved_id).unwrap();
    assert_eq!(
        p.snapshot_read(&snap, f, far + 1358 * PAGE, &mut buf),
        Ok(BLOCK)
    );
    assert_eq!(buf[0], (679 % 251 + 1) as u8);
    clean(&mut p, "after range transfer");
    std::println!("680 sparse entries detached with {writes} disk writes");
}

#[test]
fn range_removal_service_wipe_and_dead_volume_restart() {
    for publish in [true, false] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::Service);
        sparse(&mut p, v, f, 0, 85);
        let old = p.file_extents(v, f).unwrap();
        let physical: Vec<_> = old.iter().map(|(_, ptr)| copies(&p, ptr)[0]).collect();
        p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
        assert_eq!(p.stat(v, f), Err(Error::NotFound));
        if publish {
            p.commit(S).unwrap();
            assert!(p.has_background_work());
        }
        p.remove_volume(v).unwrap();
        p.commit(S).unwrap();
        let mut p = reopen(p);
        if publish {
            p.history.batch = Some(1);
            p.commit(S).unwrap();
            assert!(p.dead_volumes().contains(&v));
            p = reopen(p);
        }
        drain(&mut p, 100);
        for (_, ptr) in old {
            assert!(pending(&p, ptr).is_some())
        }
        for t in 1..=76 {
            p.commit(t * 40 * S).unwrap();
        }
        for at in physical {
            let mut buf = [1; BLOCK];
            p.disk_mut().read(at * PAGE, &mut buf).unwrap();
            assert_eq!(buf, [0; BLOCK]);
        }
        clean(&mut p, "dead service range");
    }
}

#[test]
fn unreadable_work_never_advances_or_certifies_a_writer() {
    for range in [true, false] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        sparse(&mut p, v, f, 0, 70);
        let point = save(&mut p, v, 11);
        p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
        p.commit(S).unwrap();
        let root = if range {
            p.history.records.ranges[&(v.0, 1)].root
        } else {
            drain(&mut p, 75);
            remove(&mut p, point);
            p.history.catalogue.rows[&(v.0, 1)].list
        };
        let mut p = reopen(p);
        let last = p.last_commit();
        for at in copies(&p, &root) {
            p.disk_mut().fail_reads(at * PAGE, PAGE);
        }
        let before = p.disk_mut().writes();
        assert!(p.commit(S).is_err());
        assert!(p.is_failed());
        let mut disk = p.into_disk();
        assert!(matches!(
            Pool::open(&mut disk, Mode::ReadWrite),
            Err(OpenError::Disk(DiskError::Io) | OpenError::Damaged(_))
        ));
        assert_eq!(disk.writes(), before);
        let mut ro = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
        assert_eq!(ro.last_commit(), last);
        assert!(!ro.check().unwrap().is_clean());
        drop(ro);
        let mut p =
            Pool::open(SimDisk::from_image(disk.image().to_vec()), Mode::ReadWrite).unwrap();
        drain(&mut p, 90);
        clean(&mut p, "after read failure cleared");
    }
}

#[test]
fn foreground_writes_during_drain_and_blocked_membership() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let (other, _) = add(&mut p, 2, VolumeKind::File);
    sparse(&mut p, v, f, 0, 50);
    let first = save(&mut p, v, 10);
    let old = p.file_extents(v, f).unwrap();
    let newest = save(&mut p, v, 11);
    for i in 0..14 {
        p.write(v, f, i * 2 * PAGE, &[42; BLOCK], S).unwrap();
    }
    p.history.batch = Some(1);
    let started = remove(&mut p, newest);
    assert_eq!(started.finished, None);
    assert_eq!(p.remove_snapshot(first, 501, [66; 16], S), Err(Error::Busy));
    assert_eq!(
        p.create_snapshot_set(request(&[v, other], 80, b""), S, || panic!()),
        Err(Error::Busy)
    );
    assert_eq!(p.remove_volume(v), Err(Error::Exists));
    p.write(v, f, 28 * PAGE, &[91; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    assert!(p.has_background_work());
    assert_eq!(owner(&mut p, v, old[14].1), Some((1, p.last_commit())));
    save(&mut p, other, 19);
    let mut p = reopen(p);
    assert_eq!(remove(&mut p, newest), started);
    let s = p.open_snapshot(first).unwrap();
    drain(&mut p, 50);
    for (i, (off, ptr)) in old.into_iter().take(15).enumerate() {
        let mut buf = [0; BLOCK];
        assert_eq!(p.snapshot_read(&s, f, off, &mut buf), Ok(BLOCK));
        assert_eq!(buf, [i as u8 + 1; BLOCK]);
        assert_eq!(owner(&mut p, v, ptr).unwrap().0, 1);
    }
    clean(&mut p, "foreground");
}

fn verify_crash(
    disk: SimDisk,
    window: &Window,
    point: SnapshotId,
    older: SnapshotId,
    ptr: BlockPtr,
    start: u64,
) {
    let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
    let n = q.last_commit();
    window.check(n).unwrap();
    assert_eq!(q.open_snapshot(point).is_ok(), n < start);
    let pin = q.open_snapshot(older).unwrap();
    let f = q.snapshot_lookup(&pin, ROOT_OBJ, b"a").unwrap().unwrap();
    saved(&mut q, &pin, b"a", f, &[4; BLOCK]);
    assert_eq!(q.lookup(point.volume, ROOT_OBJ, b"a"), Ok(None));
    clean(&mut q, "interrupted batch");
    let state = remove(&mut q, point);
    assert_eq!(state.started, start);
    drain(&mut q, 10);
    assert_eq!(owner(&mut q, point.volume, ptr).unwrap().0, older.number);
    assert!(pending(&q, ptr).is_none());
    verify_guard(&mut q, point.volume);
    clean(&mut q, "resumed");
    let mut q = reopen(q);
    assert!(!q.has_background_work());
    verify_guard(&mut q, point.volume);
}

#[test]
fn power_loss_at_every_step_and_again_on_first_recovery_batch() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[4; BLOCK], S).unwrap();
    add_guard(&mut p, v);
    let older = save(&mut p, v, 11);
    let ptr = p.file_extents(v, f).unwrap()[0].1;
    p.write(v, f, PAGE, &[8; BLOCK], S).unwrap();
    let point = save(&mut p, v, 12);
    p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
    p.commit(S).unwrap();
    let start = p.last_commit() + 1;
    let mut count = 0;
    for phase in 0..10 {
        let base = p.last_commit();
        let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
        p.history.batch = Some(1);
        p.disk_mut().start_trace();
        if phase == 0 {
            remove(&mut p, point);
        } else {
            p.commit(S).unwrap();
        }
        let n = p.last_commit();
        p.disk_mut().acknowledge(n);
        let steps = p.disk_mut().take_trace();
        let mut window = Window::new(base);
        for i in 0..=steps.len() {
            let disk = replay.power_cut(&mut Rng::new(0x5d00 + count));
            verify_crash(disk, &window, point, older, ptr, start);
            count += 1;
            if let Some(step) = steps.get(i) {
                window.observe(step);
                replay.replay(step);
                if let Step::Write { off, .. } = step
                    && *off == slot_block(MIN_POOL_BYTES / PAGE, 0, recent_pos(n)) * PAGE
                {
                    for mask in 0..256 {
                        verify_crash(
                            replay.cut_single_write(mask),
                            &window,
                            point,
                            older,
                            ptr,
                            start,
                        );
                        count += 1;
                    }
                }
            }
        }
        if !p.has_background_work() {
            break;
        }
        // Recover the durable slot on a fresh disk before the next trace.
        p = Pool::open(replay.power_cut(&mut Rng::new(0x5d77)), Mode::ReadWrite).unwrap();
        assert_eq!(p.last_commit(), n);
    }
    assert!(count > 1024);
    assert!(!p.has_background_work());
    std::println!("{count} cut recoveries");
}

fn sentinel() -> [u8; BLOCK] {
    let mut b = [0; BLOCK];
    Rng::new(0x5d11).fill(&mut b);
    b
}
fn add_guard(p: &mut P, v: VolId) {
    let g = p
        .create(v, ROOT_OBJ, b"guard", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, g, 0, &sentinel(), S).unwrap();
}
fn verify_guard(p: &mut P, v: VolId) {
    assert_eq!(p.uuid(), opts(0).pool_uuid);
    let g = p.lookup(v, ROOT_OBJ, b"guard").unwrap().unwrap();
    let mut b = [0; BLOCK];
    assert_eq!(p.read(v, g, 0, &mut b), Ok(BLOCK));
    assert_eq!(b, sentinel());
}

#[test]
fn private_range_reclaims_multiple_leaves_with_a_bounded_crash_safe_prefix() {
    for kind in [VolumeKind::File, VolumeKind::Service] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, kind);
        add_guard(&mut p, v);
        sparse(&mut p, v, f, 0, 401);
        let old = p.file_extents(v, f).unwrap();
        assert_eq!(old.len(), 401);
        p.set_size(v, f, 0, S).unwrap();
        let before = p.commit(S).unwrap();
        assert!(p.has_background_work());
        let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
        let mut window = Window::new(before);
        p.disk_mut().start_trace();
        let after = p.commit(S).unwrap();
        p.disk_mut().acknowledge(after);
        let steps = p.disk_mut().take_trace();
        assert_eq!((p.overruns(), p.fallbacks()), (0, 0));
        let released = old
            .iter()
            .take_while(|(_, ptr)| pending(&p, *ptr) == Some(after))
            .count();
        assert!((33..=192).contains(&released), "{kind:?}: {released}");
        for i in 0..=steps.len() {
            let disk = replay.power_cut(&mut Rng::new(0x5c10 + i as u64));
            let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
            window.check(q.last_commit()).unwrap();
            let count = if q.last_commit() == before {
                0
            } else {
                released
            };
            for (j, &(_, ptr)) in old.iter().enumerate() {
                assert_eq!(pending(&q, ptr), (j < count).then_some(after));
            }
            assert_eq!(q.stat(v, f).unwrap().size, 0);
            verify_guard(&mut q, v);
            clean(&mut q, "private prefix recovery");
            drain(&mut q, 12);
            assert_eq!((q.overruns(), q.fallbacks()), (0, 0));
            let mut q = reopen(q);
            assert!(old.iter().all(|(_, ptr)| pending(&q, *ptr).is_some()));
            verify_guard(&mut q, v);
            clean(&mut q, "private prefix settled");
            if let Some(step) = steps.get(i) {
                window.observe(step);
                replay.replay(step);
            }
        }
        std::println!(
            "{kind:?}: {released} extents, {} crash boundaries",
            steps.len() + 1
        );
    }
}

#[test]
fn detached_unlink_replay_including_first_recovery_commit() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    add_guard(&mut p, v);
    sparse(&mut p, v, f, 0, 40);
    let point = save(&mut p, v, 19);
    let mut expected = vec![0; 79 * BLOCK];
    for (i, page) in expected.chunks_mut(2 * BLOCK).enumerate() {
        page[..BLOCK].fill(i as u8 + 1);
    }
    let before = p.last_commit();
    let mut cases = 0;
    for phase in 0..2 {
        let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
        let mut window = Window::new(p.last_commit());
        p.disk_mut().start_trace();
        if phase == 0 {
            p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
        }
        let n = p.commit(S).unwrap();
        p.disk_mut().acknowledge(n);
        let steps = p.disk_mut().take_trace();
        for i in 0..=steps.len() {
            let disk = replay.power_cut(&mut Rng::new(0x5d90 + cases));
            cases += 1;
            let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
            window.check(q.last_commit()).unwrap();
            verify_guard(&mut q, v);
            let gone = q.last_commit() != before;
            assert_eq!(q.has_background_work(), gone);
            assert_eq!(q.lookup(v, ROOT_OBJ, b"a"), Ok((!gone).then_some(f)));
            if !gone {
                let mut live = vec![7; expected.len()];
                assert_eq!(q.read(v, f, 0, &mut live), Ok(expected.len()));
                assert_eq!(live, expected);
            }
            clean(&mut q, "range recovery");
            drain(&mut q, 40);
            let mut q = reopen(q);
            let pin = q.open_snapshot(point).unwrap();
            saved(&mut q, &pin, b"a", f, &expected);
            verify_guard(&mut q, v);
            clean(&mut q, "range settled");
            if let Some(step) = steps.get(i) {
                window.observe(step);
                replay.replay(step);
            }
        }
        p = Pool::open(replay.power_cut(&mut Rng::new(0x5d12)), Mode::ReadWrite).unwrap();
        assert_eq!(p.last_commit(), n);
    }
    std::println!("{cases} range cut recoveries");
}

#[test]
fn failed_flush_and_skipped_publication_preserve_the_transfer_generation() {
    for phase in 0..2 {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        add_guard(&mut p, v);
        p.write(v, f, 0, &[2; BLOCK], S).unwrap();
        let point = save(&mut p, v, 20);
        let ptr = p.file_extents(v, f).unwrap()[0].1;
        p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
        p.commit(S).unwrap();
        if phase == 1 {
            remove(&mut p, point);
        }
        let base = p.last_commit();
        let next = base + 1;
        for flush in [0, 1] {
            let disk = SimDisk::from_image(p.disk_mut().image().to_vec());
            let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
            q.disk_mut().fail_flush_after(flush);
            let result = if phase == 0 {
                q.remove_snapshot(point, 501, [181; 16], S).map(|_| ())
            } else {
                q.commit(S).map(|_| ())
            };
            assert_eq!(result, Err(Error::Disk(DiskError::Io)));
            assert!(q.is_failed());
            for seed in 0..8 {
                let disk = q.disk_mut().power_cut(&mut Rng::new(0x5d21 + seed));
                let mut r = Pool::open(disk, Mode::ReadWrite).unwrap();
                assert!([base, next].contains(&r.last_commit()));
                if flush == 0 {
                    assert_eq!(r.last_commit(), base);
                }
                let state = remove(&mut r, point);
                assert_eq!(state.started, 3);
                drain(&mut r, 5);
                assert_eq!(pending(&r, ptr), Some(4));
                verify_guard(&mut r, v);
                clean(&mut r, "flush retry");
            }
        }
        for copy in 0..2 {
            p.disk_mut().fail_writes(
                slot_block(MIN_POOL_BYTES / PAGE, copy, recent_pos(next)) * PAGE,
                PAGE,
            );
        }
        if phase == 0 {
            assert_eq!(remove(&mut p, point).started, next);
        } else {
            p.commit(S).unwrap();
        }
        assert_eq!(p.last_commit(), next + 1);
        let mut p = reopen(p);
        drain(&mut p, 5);
        assert_eq!(pending(&p, ptr), Some(if phase == 0 { 5 } else { 4 }));
        verify_guard(&mut p, v);
        clean(&mut p, "skipped slot");
    }
}
#[test]
fn forged_work_ownership_stops_a_writer() {
    use crate::format::history::{TY_RANGE, TY_REMOVAL};
    for wrong_range in [false, true] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        sparse(&mut p, v, f, 0, 50);
        let point = save(&mut p, v, 9);
        p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
        p.commit(S).unwrap();
        let (k, pos) = if wrong_range {
            (
                Key {
                    ty: TY_RANGE,
                    obj: v.0,
                    off: 1,
                },
                0,
            )
        } else {
            drain(&mut p, 50);
            remove(&mut p, point);
            let word = u64::from_le_bytes([181; 8]);
            (
                Key {
                    ty: TY_REMOVAL,
                    obj: word,
                    off: word,
                },
                24,
            )
        };
        let mut raw = p
            .pool_tree
            .get(&mut p.cache, &mut p.store, &k)
            .unwrap()
            .unwrap();
        raw[pos] ^= 8;
        p.pool_tree
            .insert(&mut p.cache, &mut p.store, k, &raw)
            .unwrap();
        // Keep this test transaction from advancing the job.
        while p
            .reserve(
                crate::allocator::Need {
                    meta: 1,
                    data: 0,
                    dup: 0,
                },
                crate::allocator::Purpose::Freeing,
            )
            .is_ok()
        {}
        p.commit(S).unwrap();
        assert!(
            p.take_events()
                .iter()
                .any(|e| matches!(e, Event::WorkDeferred { .. }))
        );
        let mut disk = p.into_disk();
        let before = disk.writes();
        assert!(matches!(
            Pool::open(&mut disk, Mode::ReadWrite),
            Err(OpenError::Damaged(_))
        ));
        assert_eq!(disk.writes(), before);
    }
}

#[test]
fn full_minimum_pool_recovers_one_step_and_finishes() {
    use crate::tests::space::fill;
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let (scratch, _) = add(&mut p, 2, VolumeKind::File);
    sparse(&mut p, v, f, 0, 96);
    let a = save(&mut p, v, 10);
    let b = auto(&mut p, v, 11);
    let mut t = S;
    fill(&mut p, scratch, "big", WINDOW as u64, 8, &mut t);
    fill(&mut p, scratch, "empty", 0, 8, &mut t);
    assert_eq!(
        p.create(scratch, ROOT_OBJ, b"full", ObjKind::File, ROOT, t),
        Err(Error::NoSpace)
    );
    p.commit(t).unwrap();
    let margin = p.store.space().margin();
    assert!(margin >= crate::snapshot::MAX_STEP_META);
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    p.commit(t).unwrap();
    let mut p = reopen(p);
    let mut batches = 0;
    for id in [b, a] {
        p.history.batch = Some(1);
        for _ in 0..180 {
            if !p.has_background_work() {
                break;
            }
            p.commit(t).unwrap();
            batches += 1;
        }
        assert!(!p.has_background_work());
        assert_eq!(p.overruns(), 0);
        assert_eq!(p.fallbacks(), 0);
        remove(&mut p, id);
        p = reopen(p);
    }
    p.history.batch = Some(1);
    drain(&mut p, 180);
    assert!(batches >= 192);
    std::println!(
        "minimum pool margin {margin} metadata blocks, {batches} steps before final removal"
    );
    clean(&mut p, "full pool restarted");
}

#[test]
fn older_timed_twin_cannot_resurrect_a_released_list() {
    for shorten in [false, true] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        p.write(v, f, 0, &[69; BLOCK], S).unwrap();
        let point = p
            .create_snapshot_set(request(&[v], 31, b"old"), 40 * S, || Ok([90; 16]))
            .unwrap()
            .members[0];
        let ptr = p.file_extents(v, f).unwrap()[0].1;
        p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
        for n in 2..=11 {
            p.commit(n * 40 * S).unwrap();
        }
        let pos = RECENT_SLOTS + 1;
        let block = slot_block(MIN_POOL_BYTES / PAGE, 0, pos);
        p.disk_mut().fail_writes(block * PAGE, PAGE);
        p.remove_snapshot(point, 501, [181; 16], 12 * 40 * S)
            .unwrap();
        p.commit(13 * 40 * S).unwrap();
        assert_eq!(pending(&p, ptr), Some(13));
        for n in 14..=24 {
            p.commit(n * 40 * S).unwrap();
            assert_eq!(pending(&p, ptr), Some(13));
        }
        let mut b = [0; BLOCK];
        p.disk_mut().read(block * PAGE, &mut b).unwrap();
        assert_eq!(crate::format::Slot::decode(&b).unwrap().commit, 11);
        assert!(p.ring.counted(0, pos).is_none());
        if shorten {
            p.press();
        }
        p.commit(25 * 40 * S).unwrap();
        if shorten {
            assert!(
                p.take_events()
                    .iter()
                    .any(|e| matches!(e, Event::KeepShortened { floor: 4 }))
            );
            assert_eq!(commits(&p), vec![22, 23, 24, 25]);
        } else {
            for n in 26..=76 {
                p.commit(n * 40 * S).unwrap();
            }
        }
        assert_eq!(pending(&p, ptr), None);
        let mut p = reopen(p);
        assert!(!commits(&p).contains(&11));
        assert_eq!(p.open_snapshot(point).err(), Some(Error::NotFound));
        clean(&mut p, "timed twin");
    }
}
