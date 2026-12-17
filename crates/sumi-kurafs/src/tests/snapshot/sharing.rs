use super::deletion::{drain, sparse};
use super::*;
use crate::tests::{
    pool::{allocation_matches, verify_with_history},
    recovery::Window,
};

fn read(p: &mut P, v: VolId, obj: ObjId, bytes: &[u8]) {
    let mut out = vec![0; bytes.len() + 1];
    assert_eq!(p.read(v, obj, 0, &mut out), Ok(bytes.len()));
    assert_eq!(&out[..bytes.len()], bytes);
}

#[test]
fn independent_inline_and_empty_objects_and_refusals() {
    for bytes in [&b""[..], b"private inline value"] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        let (service, s) = add(&mut p, 2, VolumeKind::Service);
        p.write(v, f, 0, bytes, S).unwrap();
        assert_eq!(
            p.clone_file(service, s, ROOT_OBJ, b"copy", ROOT, S),
            Err(Error::Invalid)
        );
        assert_eq!(
            p.clone_file(v, ROOT_OBJ, ROOT_OBJ, b"copy", ROOT, S),
            Err(Error::IsDir)
        );
        assert_eq!(
            p.clone_file(v, f, ROOT_OBJ, b"a", ROOT, S),
            Err(Error::Exists)
        );
        let g = p
            .clone_file(
                v,
                f,
                ROOT_OBJ,
                b"b",
                Owner {
                    uid: 7,
                    gid: 9,
                    mode: 0o640,
                },
                S,
            )
            .unwrap();
        assert_ne!(g, f);
        let st = p.stat(v, g).unwrap();
        assert_eq!((st.uid, st.gid, st.mode), (7, 9, 0o640));
        assert_eq!(p.file_reference(v, g, 0), Ok(None));
        p.write(v, f, 0, b"changed", 2 * S).unwrap();
        p.commit(2 * S).unwrap();
        let mut p = reopen(p);
        read(&mut p, v, g, bytes);
        clean(&mut p, "inline");
    }
}

#[test]
fn shared_big_clone_of_clone_and_cow_across_snapshots() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let mut data = vec![0; WINDOW];
    Rng::new(0x5e01).fill(&mut data);
    p.write(v, f, 0, &data, S).unwrap();
    let before = save(&mut p, v, 10);
    let g = p.clone_file(v, f, ROOT_OBJ, b"b", ROOT, S).unwrap();
    let h = p.clone_file(v, g, ROOT_OBJ, b"c", ROOT, S).unwrap();
    let after = save(&mut p, v, 11);
    let (ptr, count) = p.file_reference(v, g, 0).unwrap().unwrap();
    assert_eq!((ptr.blocks, count), (BIG, 3));
    for id in [h, f] {
        assert_eq!(p.file_reference(v, id, 0), Ok(Some((ptr, 3))));
    }
    p.write(v, h, PAGE - 1, b"two", 2 * S).unwrap();
    p.set_size(v, g, PAGE + 9, 2 * S).unwrap();
    p.set_size(v, g, WINDOW as u64, 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let mut p = reopen(p);
    assert_eq!(p.file_reference(v, f, 0), Ok(Some((ptr, 1))));
    let mut expected = data.clone();
    expected[BLOCK - 1..BLOCK + 2].copy_from_slice(b"two");
    read(&mut p, v, h, &expected);
    expected = data.clone();
    expected[BLOCK + 9..].fill(0);
    read(&mut p, v, g, &expected);
    read(&mut p, v, f, &data);
    p.rename(v, ROOT_OBJ, b"c", ROOT_OBJ, b"a", 3 * S).unwrap();
    p.commit(3 * S).unwrap();
    let r = p.open_snapshot(before).unwrap();
    assert_eq!(p.snapshot_lookup(&r, ROOT_OBJ, b"b"), Ok(None));
    saved(&mut p, &r, b"a", f, &data);
    let r = p.open_snapshot(after).unwrap();
    for (name, id) in [(b"a", f), (b"b", g), (b"c", h)] {
        saved(&mut p, &r, name, id, &data);
    }
    let reached = verify_with_history(p.disk_mut());
    allocation_matches(&p, &reached, "independent saved counts");
    clean(&mut p, "saved counts");
    p.rebuild_space().unwrap();
    clean(&mut p, "rebuild");
}

#[test]
fn detached_aliases_last_reference_in_both_orders() {
    for reverse in [false, true] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        sparse(&mut p, v, f, 0, 90);
        let g = p.clone_file(v, f, ROOT_OBJ, b"b", ROOT, S).unwrap();
        let point = save(&mut p, v, 10);
        let ptr = p.file_reference(v, g, 0).unwrap().unwrap().0;
        let (left, right, survivor) = if reverse {
            (b"b", b"a", f)
        } else {
            (b"a", b"b", g)
        };
        p.unlink(v, ROOT_OBJ, left, S).unwrap();
        p.commit(S).unwrap();
        let mut p = reopen(p);
        assert!(p.has_background_work());
        clean(&mut p, "two trees");
        p.history.batch = Some(1);
        p.commit(S).unwrap();
        assert_eq!(p.file_reference(v, survivor, 0), Ok(Some((ptr, 1))));
        p.unlink(v, ROOT_OBJ, right, S).unwrap();
        p.commit(S).unwrap();
        clean(&mut p, "two detached");
        let mut p = reopen(p);
        drain(&mut p, 210);
        p.remove_snapshot(point, 501, [91; 16], S).unwrap();
        drain(&mut p, 110);
        assert!(p.store.space().pending().keys().any(|k| k.1 == ptr.addr));
        clean(&mut p, "both gone");
    }
}

#[test]
fn shared_dead_volume_retires_each_extent_once() {
    for detached in [false, true] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        sparse(&mut p, v, f, 0, 60);
        let g = p.clone_file(v, f, ROOT_OBJ, b"b", ROOT, S).unwrap();
        p.clone_file(v, g, ROOT_OBJ, b"c", ROOT, S).unwrap();
        if detached {
            p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
            p.commit(S).unwrap();
        }
        p.remove_volume(v).unwrap();
        p.commit(S).unwrap();
        let mut p = reopen(p);
        for i in 0..120 {
            if !p.has_background_work() {
                break;
            }
            p.commit(S).unwrap();
            clean(&mut p, "dead, counts");
            assert!(
                !p.take_events()
                    .iter()
                    .any(|e| matches!(e, Event::DeadSkipped { .. }))
            );
            if i == 12 {
                p = reopen(p);
            }
        }
        drain(&mut p, 1);
        clean(&mut p, "dead and gone");
    }
}

#[test]
fn staging_conflicts_quota_and_lost_lease_never_publish() {
    for reason in 0..5 {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        sparse(&mut p, v, f, 0, 55);
        let mut job = p.begin_clone(v, f, ROOT_OBJ, b"new", ROOT, S).unwrap();
        let budget = |b: CloneBudget| {
            assert_eq!(b.owner, ROOT);
            assert_eq!(b.volume, v);
            assert!(b.metadata_blocks > 0 && b.extents <= 16);
            Ok(())
        };
        assert_eq!(p.advance_clone(&mut job, S, budget), Ok(None));
        assert_eq!(p.lookup(v, ROOT_OBJ, b"new"), Ok(None));
        let staged = p.history.records.stage.unwrap();
        assert_eq!(p.stat(v, staged.obj), Err(Error::NotFound));
        assert_eq!(
            p.create_snapshot_set(request(&[v], 31, b"x"), S, || panic!()),
            Err(Error::Busy)
        );
        assert_eq!(p.remove_volume(v), Err(Error::Busy));
        let reached = verify_with_history(p.disk_mut());
        allocation_matches(&p, &reached, "independent staged ownership");
        clean(&mut p, "prefix");
        match reason {
            0 => {
                p.write(v, f, 0, b"changed", S).unwrap();
                p.commit(S).unwrap();
                assert_eq!(p.advance_clone(&mut job, S, budget), Err(Error::Busy));
            }
            1 => {
                p.create(v, ROOT_OBJ, b"new", ObjKind::File, ROOT, S)
                    .unwrap();
                assert_eq!(p.advance_clone(&mut job, S, budget), Err(Error::Exists));
            }
            2 => {
                let before = p.last_commit();
                assert_eq!(
                    p.advance_clone(&mut job, S, |_| Err(Error::NoSpace)),
                    Err(Error::NoSpace)
                );
                assert_eq!(p.last_commit(), before);
            }
            3 => {
                p = reopen(p);
                assert_eq!(p.advance_clone(&mut job, S, budget), Err(Error::Invalid));
            }
            _ => {
                p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
                assert_eq!(p.advance_clone(&mut job, S, budget), Err(Error::NotFound));
            }
        }
        drop(job);
        assert!(p.has_background_work());
        drain(&mut p, 120);
        let mut p = reopen(p);
        assert_eq!(
            p.lookup(v, ROOT_OBJ, b"new").unwrap().is_some(),
            reason == 1
        );
        if reason != 4 {
            assert_eq!(p.file_reference(v, f, 0).unwrap().unwrap().1, 1);
        }
        clean(&mut p, "aborted");
    }
}

#[test]
fn missing_or_forged_counts_and_private_owner_refuse_writes() {
    use crate::format::{
        Key,
        history::{Shared, TY_STAGE},
    };
    for case in 0..4 {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        sparse(&mut p, v, f, 0, 20);
        let mut c = p.begin_clone(v, f, ROOT_OBJ, b"copy", ROOT, S).unwrap();
        assert_eq!(p.advance_clone(&mut c, S, |_| Ok(())), Ok(None));
        let s = p.history.records.stage.unwrap();
        let (ptr, n) = p.file_reference(v, f, 0).unwrap().unwrap();
        assert_eq!(n, 2);
        let k = crate::clone::key(ptr.addr);
        match case {
            0 => {
                p.vdel(v, &k).unwrap().unwrap();
            }
            1 => {
                p.vput(v, k, &Shared { ptr, count: 3 }.encode(k).unwrap())
                    .unwrap();
            }
            2 => {
                let k = Key {
                    obj: v.0,
                    ty: TY_STAGE,
                    off: s.obj.0,
                };
                p.pool_tree
                    .remove(&mut p.cache, &mut p.store, &k)
                    .unwrap()
                    .unwrap();
            }
            _ => {
                let mut other = ptr;
                other.birth += 1;
                p.vput(
                    v,
                    k,
                    &Shared {
                        ptr: other,
                        count: 2,
                    }
                    .encode(k)
                    .unwrap(),
                )
                .unwrap();
            }
        }
        p.commit(S).unwrap();
        let mut disk = p.into_disk();
        let before = disk.writes();
        assert!(
            matches!(
                Pool::open(&mut disk, Mode::ReadWrite),
                Err(OpenError::Damaged(_))
            ),
            "case {case}"
        );
        assert_eq!(disk.writes(), before);
        let mut ro = Pool::open(disk, Mode::ReadOnly).unwrap();
        assert!(!ro.check().unwrap().is_clean());
    }
}

#[test]
fn failed_final_flush_or_skipped_slot_never_double_counts() {
    for skip in [0, 1, 2] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        sparse(&mut p, v, f, 0, 20);
        let mut c = p.begin_clone(v, f, ROOT_OBJ, b"copy", ROOT, S).unwrap();
        assert_eq!(p.advance_clone(&mut c, S, |_| Ok(())), Ok(None));
        let base = p.last_commit();
        if skip < 2 {
            p.disk_mut().fail_flush_after(skip);
            assert_eq!(
                p.advance_clone(&mut c, S, |_| Ok(())),
                Err(Error::Disk(DiskError::Io))
            );
            assert!(p.is_failed());
        } else {
            for copy in 0..2 {
                p.disk_mut().fail_writes(
                    slot_block(MIN_POOL_BYTES / PAGE, copy, recent_pos(base + 1)) * PAGE,
                    PAGE,
                );
            }
            assert!(p.advance_clone(&mut c, S, |_| Ok(())).unwrap().is_some());
            assert_eq!(p.last_commit(), base + 2);
        }
        for seed in 0..8 {
            let disk = p.disk_mut().power_cut(&mut Rng::new(0x5e31 + seed));
            let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
            let published = q.lookup(v, ROOT_OBJ, b"copy").unwrap();
            assert_eq!(published.is_some(), q.last_commit() > base);
            if skip == 0 {
                assert!(published.is_none());
            }
            if skip == 2 {
                assert!(published.is_some());
            }
            drain(&mut q, 40);
            let (ptr, count) = q.file_reference(v, f, 0).unwrap().unwrap();
            assert_eq!(count, if published.is_some() { 2 } else { 1 });
            if let Some(obj) = published {
                assert_eq!(q.file_reference(v, obj, 0), Ok(Some((ptr, 2))));
            }
            clean(&mut q, "failed clone publication");
        }
    }
}

#[test]
fn shared_cleanup_survives_a_full_minimum_pool_and_restart() {
    use crate::tests::space::fill;
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let (scratch, _) = add(&mut p, 2, VolumeKind::File);
    sparse(&mut p, v, f, 0, 96);
    let copy = p.clone_file(v, f, ROOT_OBJ, b"copy", ROOT, S).unwrap();
    let point = save(&mut p, v, 10);
    let mut p = reopen(p);
    let mut t = S;
    fill(&mut p, scratch, "big", WINDOW as u64, 8, &mut t);
    fill(&mut p, scratch, "empty", 0, 8, &mut t);
    assert_eq!(
        p.create(scratch, ROOT_OBJ, b"full", ObjKind::File, ROOT, t),
        Err(Error::NoSpace)
    );
    // A pressure commit may shorten the ring and recover more space.
    // Probe refusal while the normal margin is still exhausted.
    assert_eq!(
        p.clone_file(v, f, ROOT_OBJ, b"denied", ROOT, t),
        Err(Error::NoSpace)
    );
    assert_eq!(p.lookup(v, ROOT_OBJ, b"denied"), Ok(None));
    p.unlink(v, ROOT_OBJ, b"a", t).unwrap();
    p.commit(t).unwrap();
    let mut p = reopen(p);
    p.history.batch = Some(1);
    drain(&mut p, 125);
    assert_eq!(p.file_reference(v, copy, 0).unwrap().unwrap().1, 1);
    p.unlink(v, ROOT_OBJ, b"copy", t).unwrap();
    p.commit(t).unwrap();
    drain(&mut p, 140);
    let mut p = reopen(p);
    let h = p.open_snapshot(point).unwrap();
    let mut b = [0; BLOCK];
    assert_eq!(p.snapshot_read(&h, f, 0, &mut b), Ok(BLOCK));
    assert_eq!(b, [1; BLOCK]);
    assert_eq!(
        p.remove_snapshot(point, 501, [201; 16], S),
        Err(Error::Busy)
    );
    drop(h);
    p.remove_snapshot(point, 501, [201; 16], S).unwrap();
    drain(&mut p, 150);
    assert_eq!(p.fallbacks(), 0);
    clean(&mut p, "full pool shared cleanup");
}

#[test]
fn private_batches_and_final_name_survive_power_cuts() {
    replay_batches(false);
}

#[test]
fn second_power_cut_during_prefix_cleanup_and_first_decrement() {
    replay_batches(true);
}

fn replay_batches(recover: bool) {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let (other, guard) = add(&mut p, 2, VolumeKind::Service);
    let mut sentinel = vec![0; BLOCK];
    Rng::new(0x5e21).fill(&mut sentinel);
    p.write(other, guard, 0, &sentinel, S).unwrap();
    sparse(&mut p, v, f, 0, 35);
    let mut bytes = vec![0; 69 * BLOCK];
    for i in 0..35 {
        bytes[2 * i * BLOCK..(2 * i + 1) * BLOCK].fill(i as u8 + 1);
    }
    let mut session = p.begin_clone(v, f, ROOT_OBJ, b"copy", ROOT, S).unwrap();
    let mut cases = 0;
    for batch in 0..8 {
        if recover && batch == 1 {
            p = reopen(p);
            assert!(p.abandoned());
        }
        let base = p.last_commit();
        let mut d = SimDisk::from_image(p.disk_mut().image().to_vec());
        p.disk_mut().start_trace();
        let output = if recover && batch > 0 {
            p.commit(S).unwrap();
            assert!(!p.abandoned());
            None
        } else {
            p.advance_clone(&mut session, S, |_| Ok(())).unwrap()
        };
        let n = p.last_commit();
        p.disk_mut().acknowledge(n);
        let steps = p.disk_mut().take_trace();
        let mut window = Window::new(base);
        let mut verify = |disk, window: &Window| {
            let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
            window.check(q.last_commit()).unwrap();
            assert_eq!(q.uuid(), opts(0).pool_uuid);
            let name = if q.last_commit() == n { output } else { None };
            assert_eq!(q.lookup(v, ROOT_OBJ, b"copy"), Ok(name));
            clean(&mut q, "interrupted copy");
            drain(&mut q, 45);
            let mut q = reopen(q);
            read(&mut q, v, f, &bytes);
            read(&mut q, other, guard, &sentinel);
            if let Some(id) = name {
                read(&mut q, v, id, &bytes);
            }
            assert_eq!(
                q.file_reference(v, f, 0).unwrap().unwrap().1,
                if name.is_some() { 2 } else { 1 }
            );
            clean(&mut q, "recovered copy");
            cases += 1;
        };
        for i in 0..=steps.len() {
            verify(d.power_cut(&mut Rng::new(0x5e22 + i as u64)), &window);
            if let Some(step) = steps.get(i) {
                window.observe(step);
                d.replay(step);
                if let Step::Write { off, .. } = step
                    && *off == slot_block(MIN_POOL_BYTES / PAGE, 0, recent_pos(n)) * PAGE
                {
                    for mask in 0..256 {
                        verify(d.cut_single_write(mask), &window);
                    }
                }
            }
        }
        if output.is_some() || recover && batch == 2 {
            break;
        }
    }
    assert_eq!(p.lookup(v, ROOT_OBJ, b"copy").unwrap().is_some(), !recover);
    std::println!("clone cut recoveries {cases}, cleanup={recover}");
}

#[cfg(feature = "stage6-fixtures")]
mod policy {
    use super::*;
    use crate::sim::Attempt;

    fn change(p: &mut P, v: VolId, copies: u8) {
        let volume = p.vol_mut(v).unwrap();
        volume.room.copies = copies;
        volume.room.policy_generation += 1;
        volume.dirty = true;
        p.commit(S).unwrap();
    }

    fn reject(p: &mut P, v: VolId, job: &mut CloneSession) {
        let before = p.last_commit();
        let reserved = p.store.space().reserved();
        p.disk_mut().start_attempts();
        let mut admitted = false;
        let result = p.advance_clone(job, S, |_| {
            admitted = true;
            Ok(())
        });
        assert_eq!(result, Err(Error::Busy));
        assert!(!admitted);
        assert!(
            p.disk_mut()
                .take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
        assert_eq!(p.last_commit(), before);
        assert_eq!(p.store.space().reserved(), reserved);
        assert_eq!(p.lookup(v, ROOT_OBJ, b"copy"), Ok(None));
        assert_eq!(p.advance_clone(job, S, |_| panic!()), Err(Error::Invalid));
        assert!(!p.is_failed());
    }

    #[test]
    fn clone_policy_change_or_reversal_invalidates_a_staged_prefix() {
        for reverse in [false, true] {
            let mut p = fresh();
            let (v, f) = add(&mut p, 1, VolumeKind::File);
            sparse(&mut p, v, f, 0, 1);
            change(&mut p, v, 2);
            sparse(&mut p, v, f, 2 * PAGE, 16);
            change(&mut p, v, 1);
            let first = p.file_reference(v, f, 0).unwrap().unwrap().0;
            let last = p.file_reference(v, f, 32 * PAGE).unwrap().unwrap().0;
            assert_eq!(copies(&p, &first).len(), 1);
            assert_eq!(copies(&p, &last).len(), 2);

            // The only weak extent is in the invisible prefix. A check
            // of just the remaining items would admit this clone.
            let mut job = p.begin_clone(v, f, ROOT_OBJ, b"copy", ROOT, S).unwrap();
            assert_eq!(p.advance_clone(&mut job, S, |_| Ok(())), Ok(None));
            assert_eq!(p.file_reference(v, f, 0), Ok(Some((first, 2))));
            change(&mut p, v, 2);
            if reverse {
                change(&mut p, v, 1);
            }
            reject(&mut p, v, &mut job);
            assert!(p.has_background_work());
            assert_eq!(p.file_reference(v, f, 0), Ok(Some((first, 2))));
            assert_eq!(p.file_reference(v, f, 32 * PAGE), Ok(Some((last, 1))));
            let mut p = reopen(p);
            drain(&mut p, 40);
            assert_eq!(p.lookup(v, ROOT_OBJ, b"copy"), Ok(None));
            assert_eq!(p.file_reference(v, f, 0), Ok(Some((first, 1))));
            assert_eq!(p.file_reference(v, f, 32 * PAGE), Ok(Some((last, 1))));
            clean(&mut p, "stale clone prefix reaped");
        }
    }

    #[test]
    fn clone_policy_checked_before_first_batch_and_stronger_bytes_stay_shared() {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        change(&mut p, v, 2);
        sparse(&mut p, v, f, 0, 1);
        let mut job = p.begin_clone(v, f, ROOT_OBJ, b"copy", ROOT, S).unwrap();
        let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
        // Simulate an inconsistent in-memory target. Refuse even
        // before publication advances the policy generation.
        p.vol_mut(v).unwrap().room.copies = 1;
        reject(&mut p, v, &mut job);
        assert!(!p.has_background_work());
        change(&mut p, v, 1);
        let g = p.clone_file(v, f, ROOT_OBJ, b"copy", ROOT, S).unwrap();
        let mut p = reopen(p);
        assert_eq!(copies(&p, &ptr).len(), 2);
        for id in [f, g] {
            assert_eq!(p.file_reference(v, id, 0), Ok(Some((ptr, 2))));
        }
        clean(&mut p, "stronger shared data");
    }
}
