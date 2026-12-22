//! Client-side expectations for active snapshots. Inputs and expected file
//! contents come from the scenario, independent of the retention lists.
use super::{
    check::clean,
    pool::{S, allocated, copies, opts},
    volume::ROOT,
};
use crate::{
    ring::{recent_pos, slot_block},
    sim::{Rng, SimDisk, Step},
    *,
};
use std::{format, vec, vec::Vec};

mod deletion;
mod timing;
mod sharing;
mod quota;
mod purge;
mod qualification;
mod recovery;
type P = Pool<SimDisk>;
const PAGE: u64 = BLOCK as u64;
const WINDOW: usize = BIG as usize * BLOCK;

fn fresh() -> P {
    Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts(0)).unwrap()
}
fn add(p: &mut P, n: u8, kind: VolumeKind) -> (VolId, ObjId) {
    let v = p
        .create_volume(&format!("v{n}"), [n; 16], kind, ROOT, S)
        .unwrap();
    let f = p.create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, S).unwrap();
    (v, f)
}
fn request<'a>(members: &'a [VolId], set: u8, label: &'a [u8]) -> SnapshotRequest<'a> {
    SnapshotRequest {
        members,
        principal: 501,
        set: [set; 16],
        kind: SnapshotKind::Manual,
        utc_ns: Some(S),
        bucket: 0,
        label,
    }
}
fn save(p: &mut P, v: VolId, n: u8) -> SnapshotId {
    let result = p
        .create_snapshot_set(request(&[v], n, b""), S, || Ok([n + 100; 16]))
        .unwrap();
    assert_eq!(result.publication, Some(p.last_commit()));
    result.members[0]
}
fn saved<D: Disk>(
    p: &mut Pool<D>,
    reader: &SnapshotReader,
    name: &[u8],
    file: ObjId,
    bytes: &[u8],
) {
    assert_eq!(p.snapshot_lookup(reader, ROOT_OBJ, name), Ok(Some(file)));
    assert_eq!(
        p.snapshot_stat(reader, file).unwrap().size,
        bytes.len() as u64
    );
    let mut out = vec![0xda; bytes.len() + 1];
    assert_eq!(p.snapshot_read(reader, file, 0, &mut out), Ok(bytes.len()));
    assert!(out[..bytes.len()] == *bytes, "saved content changed");
    assert_eq!(out[bytes.len()], 0xda);
    assert_eq!(p.snapshot_read(reader, file, u64::MAX, &mut out), Ok(0));
}
fn reopen(p: P) -> P {
    Pool::open(p.into_disk(), Mode::ReadWrite).unwrap()
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn a_named_snapshot_is_not_rewind_room() {
    let mut t = 1_000 * S;
    let (mut p, v) = super::space::pool(&mut t);
    let files = super::space::fill(&mut p, v, "f", super::pool::MIB, 8, &mut t);
    let (_, target, data) = files.last().unwrap();
    assert!(data.is_empty());
    let point = p
        .create_snapshot_set(request(&[v], 50, b"before-unlink"), t, || Ok([51; 16]))
        .unwrap()
        .members[0];
    for (name, _, _) in files.iter().take(2) {
        p.unlink(v, ROOT_OBJ, name, t).unwrap();
    }
    for _ in 0..4 {
        super::space::commit(&mut p, &mut t);
    }
    // Same deletion and age as the ordinary pressure test. The named
    // snapshot still owns those extents even if older rewind points go.
    let (name, file, body) = &files[0];
    let mut blocked = true;
    assert_eq!(
        p.write_with_rewind_check(v, *target, 0, body, t, Some(&mut blocked)),
        Err(Error::NoSpace)
    );
    assert!(!blocked);
    let reader = p.open_snapshot(point).unwrap();
    saved(&mut p, &reader, name, *file, body);
}

#[test]
fn refused_space_keeps_dirty_work_and_does_not_consume_a_number() {
    use crate::allocator::{Need, Purpose};
    let mut p = fresh();
    let (a, f) = add(&mut p, 1, VolumeKind::File);
    let (b, _) = add(&mut p, 2, VolumeKind::File);
    p.write(a, f, 0, b"existing work", S).unwrap();
    // Model a batch which has already reserved nearly all remaining room.
    let call = Need::call(0, 0);
    while p.reserve(call, Purpose::Normal).is_ok() {}
    let before = p.store.space().reserved();
    let mut next = 60;
    let r = p.create_snapshot_set(request(&[a, b], 55, b"both"), S, || {
        next += 1;
        Ok([next; 16])
    });
    assert_eq!(r, Err(Error::NoSpace));
    assert_eq!(p.store.space().reserved(), before);
    assert_eq!(p.last_commit(), 0);
    p.commit(S).unwrap();
    let mut p = reopen(p);
    for v in [a, b] {
        assert!(p.snapshots(v).unwrap().is_empty());
    }
    let id = save(&mut p, a, 40);
    assert_eq!(id.number, 1);
    let h = p.open_snapshot(id).unwrap();
    saved(&mut p, &h, b"a", f, b"existing work");
}

#[test]
fn missing_list_can_never_authorise_a_writer() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[88; BLOCK], S).unwrap();
    let a = save(&mut p, v, 30);
    p.write(v, f, 0, &[99; BLOCK], S).unwrap();
    p.commit(2 * S).unwrap();
    let list = p.history.catalogue.rows[&(v.0, a.number)].list;
    for at in copies(&p, &list) {
        p.disk_mut().corrupt(at * PAGE, &[1]);
    }
    let mut disk = p.into_disk();
    let before = disk.writes();
    assert!(matches!(
        Pool::open(&mut disk, Mode::ReadWrite),
        Err(OpenError::Damaged(_))
    ));
    assert_eq!(disk.writes(), before);
    let mut p = Pool::open(disk, Mode::ReadOnly).unwrap();
    assert!(!p.check().unwrap().is_clean());
    let h = p.open_snapshot(a).unwrap();
    saved(&mut p, &h, b"a", f, &[88; BLOCK]);
}

#[test]
fn missing_binding_or_forged_hold_count_stops_open() {
    use crate::format::{
        Key,
        history::{TY_HOLD, TY_SET},
    };
    for ty in [TY_SET, TY_HOLD] {
        let mut p = fresh();
        let (v, _) = add(&mut p, 1, VolumeKind::File);
        let id = save(&mut p, v, 20);
        p.set_snapshot_hold(
            id,
            HoldToken {
                principal: 42,
                token: [21; 16],
            },
            true,
            S,
        )
        .unwrap();
        let n = u64::from_le_bytes([if ty == TY_SET { 20 } else { 21 }; 8]);
        let key = Key { ty, obj: n, off: n };
        assert!(
            p.pool_tree
                .remove(&mut p.cache, &mut p.store, &key)
                .unwrap()
                .is_some()
        );
        p.commit(3 * S).unwrap();
        assert!(!p.check().unwrap().is_clean());
        assert!(matches!(
            Pool::open(p.into_disk(), Mode::ReadWrite),
            Err(OpenError::Damaged(_))
        ));
    }
}

#[test]
fn service_wipes_do_not_cross_the_saved_volume_boundary() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let (service, secret) = add(&mut p, 2, VolumeKind::Service);
    for (vol, obj) in [(v, f), (service, secret)] {
        p.write(vol, obj, 0, &[0x91; BLOCK], S).unwrap();
    }
    let id = save(&mut p, v, 20);
    let secret_data = p.file_extents(service, secret).unwrap()[0].1;
    let secret_root = p.vol(service).unwrap().disk_root.unwrap();
    let protected = p.file_extents(v, f).unwrap()[0].1;
    let mut targets = copies(&p, &secret_data);
    let data_copies = if crate::format::STAGE6 { 2 } else { 1 };
    assert_eq!(targets.len(), data_copies);
    targets.extend(copies(&p, &secret_root));
    targets.sort_unstable();
    targets.dedup();
    assert_eq!(
        targets.len(),
        data_copies + 2,
        "distinct data and root blocks"
    );
    for vol in [v, service] {
        p.unlink(vol, ROOT_OBJ, b"a", 2 * S).unwrap();
    }
    p.commit(2 * S).unwrap();
    assert!(p.store.space().wipes(secret_data.addr));
    assert!(p.store.space().wipes(secret_root.addr));
    assert!(!p.store.space().wipes(protected.addr));
    for n in 3..=85 {
        p.commit(n * 10 * S).unwrap();
    }
    for at in targets {
        let mut buf = [1; BLOCK];
        p.disk_mut().read(at * PAGE, &mut buf).unwrap();
        assert!(buf.iter().all(|&b| b == 0), "service copy {at} left behind");
    }
    let mut p = reopen(p);
    let r = p.open_snapshot(id).unwrap();
    saved(&mut p, &r, b"a", f, &[0x91; BLOCK]);
    clean(&mut p, "separate wipe");
}

#[test]
fn cuts_across_unrelated_births_do_not_retain_intermediate_writes() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[5; BLOCK], S).unwrap();
    let a = save(&mut p, v, 10);
    p.write(v, f, 0, &[6; BLOCK], S).unwrap();
    p.commit(2 * S).unwrap();
    let middle = p.file_extents(v, f).unwrap()[0].1;
    p.write(v, f, 0, &[7; BLOCK], 3 * S).unwrap();
    let b = save(&mut p, v, 11);
    assert!(p.store.space().pending().contains_key(&(3, middle.addr)));
    p.write(v, f, 0, &[8; BLOCK], 4 * S).unwrap();
    p.commit(4 * S).unwrap();
    let mut q = reopen(p);
    for (point, byte) in [(a, 5), (b, 7)] {
        let r = q.open_snapshot(point).unwrap();
        saved(&mut q, &r, b"a", f, &[byte; BLOCK]);
    }
    clean(&mut q, "intermediate");
}

#[test]
fn same_commit_readers_ignore_live_dirty_pages_rename_and_unlink() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, b"first", S).unwrap();
    let a = save(&mut p, v, 10);
    let first = p.open_snapshot(a).unwrap();
    let other = p.open_snapshot(a).unwrap();
    p.write(v, f, 0, &[7; BLOCK], S).unwrap();
    p.rename(v, ROOT_OBJ, b"a", ROOT_OBJ, b"b", S).unwrap();
    saved(&mut p, &first, b"a", f, b"first");
    let b = save(&mut p, v, 11);
    let second = p.open_snapshot(b).unwrap();
    p.write(v, f, 0, b"lost", S).unwrap();
    p.unlink(v, ROOT_OBJ, b"b", S).unwrap();
    p.commit(2 * S).unwrap();
    assert_eq!(p.lookup(v, ROOT_OBJ, b"b"), Ok(None));
    saved(&mut p, &other, b"a", f, b"first");
    saved(&mut p, &second, b"b", f, &[7; BLOCK]);
    assert_eq!(
        p.snapshot_read_dir(&first, ROOT_OBJ, 0, 1).unwrap().entries[0].name,
        b"a"
    );
    assert_eq!(p.remove_volume(v), Err(Error::Exists));
    clean(&mut p, "unlinked");
    let mut p = reopen(p);
    assert_eq!(p.snapshot_stat(&first, f), Err(Error::NotFound));
    for (point, name, want) in [(a, b"a", b"first".as_slice()), (b, b"b", &[7; BLOCK])] {
        let r = p.open_snapshot(point).unwrap();
        saved(&mut p, &r, name, f, want);
    }
    clean(&mut p, "reopened");
}

/// Record the original on-disk addresses from the live tree before its
/// replacement. This oracle never consults retention records.
fn capture_live(p: &mut P, v: VolId) -> Vec<(u64, format::BlockPtr)> {
    let mut pointers = p.vol_blocks(v).unwrap();
    pointers.extend(p.vol_data(v).unwrap());
    pointers
        .into_iter()
        .flat_map(|ptr| copies(p, &ptr).into_iter().map(move |at| (at, ptr)))
        .collect()
}

#[test]
fn repeated_cuts_survive_big_conversion_and_ring_expiry() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let mut old = vec![0; WINDOW];
    Rng::new(0x5c).fill(&mut old);
    p.write(v, f, 0, &old, S).unwrap();
    let a = save(&mut p, v, 12);
    let b = save(&mut p, v, 13);
    let mut expected = capture_live(&mut p, v);
    let data = p.file_extents(v, f).unwrap()[0].1;
    assert_eq!(data.blocks, BIG);
    let base = copies(&p, &data)[0];
    p.set_size(v, f, PAGE + 17, S).unwrap();
    let c = save(&mut p, v, 14);
    expected.extend(capture_live(&mut p, v));
    p.set_size(v, f, 9, S).unwrap();
    let d = save(&mut p, v, 15);
    expected.extend(capture_live(&mut p, v));
    for n in 1..=90 {
        p.write(v, f, 0, &[n as u8; BLOCK], n * S).unwrap();
        p.commit(n * 10 * S).unwrap();
    }
    assert!(p.kept_roots().iter().all(|r| r.commit > 4));
    let mut p = reopen(p);
    let (used, pending) = allocated(&p);
    for at in base..base + u64::from(BIG) {
        assert!(used.contains(&at) && !pending.contains(&at));
    }
    for (point, size) in [(a, WINDOW), (b, WINDOW), (c, BLOCK + 17), (d, 9)] {
        let r = p.open_snapshot(point).unwrap();
        saved(&mut p, &r, b"a", f, &old[..size]);
    }
    // The original verifier covers ordinary ring roots only. Each
    // nonempty list in this workload is one leaf with no superseded
    // version still kept. Check every stripe against its original digest.
    let mut reached = super::pool::verify_kept_roots(p.disk_mut());
    for row in p.history.catalogue.rows.values() {
        let ptr = row.list;
        if !ptr.is_null() {
            assert_eq!(ptr.level, 0);
            expected.extend(copies(&p, &ptr).into_iter().map(|at| (at, ptr)));
        }
    }
    for (at, ptr) in expected {
        let mut bytes = vec![0; usize::from(ptr.blocks) * BLOCK];
        p.disk_mut().read(at * PAGE, &mut bytes).unwrap();
        assert_eq!(*blake3::hash(&bytes).as_bytes(), ptr.checksum);
        reached.extend(at..at + u64::from(ptr.blocks));
    }
    super::pool::allocation_matches(&p, &reached, "original addresses");
    clean(&mut p, "past expiry");
    p.rebuild_space().unwrap();
    assert_eq!(allocated(&p), (used, pending));
}

#[test]
fn refused_sets_leave_every_member_and_prior_dirty_data_alone() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let (s, _) = add(&mut p, 2, VolumeKind::Service);
    let (w, _) = add(&mut p, 3, VolumeKind::Sealed);
    p.write(v, f, 0, b"keep", S).unwrap();
    let before = (
        p.last_commit(),
        p.store.space().reserved(),
        p.disk_mut().writes(),
    );
    for req in [
        request(&[v, s], 10, b""),
        request(&[v, v], 11, b""),
        request(&[v, w], 12, b"bad/name"),
        request(&[v, VolId(33)], 13, b""),
        request(&[v, w], 14, b"duplicate-guid"),
    ] {
        assert!(p.create_snapshot_set(req, S, || Ok([90; 16])).is_err());
    }
    let mut first = true;
    assert_eq!(
        p.create_snapshot_set(request(&[v, w], 10, b""), S, || {
            if core::mem::take(&mut first) {
                Ok([85; 16])
            } else {
                Err(Error::Disk(DiskError::Io))
            }
        }),
        Err(Error::Disk(DiskError::Io))
    );
    assert_eq!(
        (
            p.last_commit(),
            p.store.space().reserved(),
            p.disk_mut().writes()
        ),
        before
    );
    for vol in [v, s, w] {
        assert!(p.snapshots(vol).unwrap().is_empty());
    }
    let id = save(&mut p, v, 20);
    assert_eq!(id.number, 1);
    let r = p.open_snapshot(id).unwrap();
    saved(&mut p, &r, b"a", f, b"keep");
    clean(&mut p, "refusals");
}

#[test]
fn lost_replies_bind_sets_and_holds_to_their_owner() {
    let mut p = fresh();
    let (v, _) = add(&mut p, 1, VolumeKind::File);
    let vols = [v];
    let req = request(&vols, 30, b"checkpoint");
    let result = p.create_snapshot_set(req, S, || Ok([42; 16])).unwrap();
    let a = result.members[0];
    let token = HoldToken {
        principal: 501,
        token: [22; 16],
    };
    p.set_snapshot_hold(a, token, true, S).unwrap();
    let mut p = reopen(p);
    let before = p.last_commit();
    let replay = p
        .create_snapshot_set(req, 2 * S, || panic!("retry must not consume entropy"))
        .unwrap();
    assert_eq!(replay.members, result.members);
    assert_eq!(replay.publication, None);
    for bad in [
        SnapshotRequest {
            principal: 502,
            ..req
        },
        SnapshotRequest {
            label: b"changed",
            ..req
        },
        SnapshotRequest {
            set: [31; 16],
            ..req
        },
    ] {
        assert_eq!(
            p.create_snapshot_set(bad, S, || Ok([43; 16])),
            Err(Error::Exists)
        );
    }
    let foreign = HoldToken {
        principal: 502,
        ..token
    };
    assert_eq!(
        p.set_snapshot_hold(a, foreign, false, S),
        Err(Error::Exists)
    );
    p.set_snapshot_hold(a, token, true, 2 * S).unwrap();
    assert_eq!(p.last_commit(), before);
    assert_eq!(p.snapshots(v).unwrap()[0].holds, 1);
    p.set_snapshot_hold(a, token, false, 3 * S).unwrap();
    let mut p = reopen(p);
    p.set_snapshot_hold(a, token, false, 4 * S).unwrap();
    assert_eq!(p.last_commit(), before + 1);
    assert_eq!(p.set_snapshot_hold(a, token, true, S), Err(Error::Exists));
    assert_eq!(p.snapshots(v).unwrap()[0].holds, 0);
    clean(&mut p, "retries");
}

#[test]
fn refused_slot_keeps_generation_separate_from_publication() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, &[49; BLOCK], S).unwrap();
    for copy in 0..2 {
        let block = slot_block(MIN_POOL_BYTES / PAGE, copy, recent_pos(1));
        p.disk_mut().fail_writes(block * PAGE, PAGE);
    }
    let set = p
        .create_snapshot_set(request(&[v], 20, b""), S, || Ok([80; 16]))
        .unwrap();
    assert_eq!((set.cut, set.publication), (1, Some(2)));
    p.write(v, f, 0, &[72; BLOCK], S).unwrap();
    p.commit(3 * S).unwrap();
    let mut q = reopen(p);
    let reader = q.open_snapshot(set.members[0]).unwrap();
    saved(&mut q, &reader, b"a", f, &[49; BLOCK]);
    clean(&mut q, "skipped slot");
}

fn capture_four(p: &mut P, pairs: &[(VolId, ObjId)]) -> SavedSet {
    let volumes: Vec<_> = pairs.iter().map(|(v, _)| *v).collect();
    for &(v, f) in pairs {
        p.write(v, f, 0, &[v.0 as u8 + 10; BLOCK], 2 * S).unwrap();
    }
    let req = SnapshotRequest {
        kind: SnapshotKind::Protected,
        ..request(&volumes, 50, b"update")
    };
    let mut next = 60;
    p.create_snapshot_set(req, 2 * S, || {
        next += 1;
        Ok([next; 16])
    })
    .unwrap()
}

fn verify_four(
    mut disk: SimDisk,
    window: &super::recovery::Window,
    pairs: &[(VolId, ObjId)],
    original: SnapshotId,
    sentinel: &[u8],
) {
    let mut p = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
    let n = p.last_commit();
    window.check(n).unwrap();
    assert_eq!(p.uuid(), opts(0).pool_uuid);
    let r = p.open_snapshot(original).unwrap();
    saved(&mut p, &r, b"a", pairs[0].1, &[1; BLOCK]);
    for &(v, f) in pairs {
        let expected = if n == 2 { 10 } else { 0 } + v.0 as u8;
        let mut bytes = [0; BLOCK];
        assert_eq!(p.read(v, f, 0, &mut bytes), Ok(BLOCK));
        assert!(bytes.iter().all(|&b| b == expected));
        let snaps = p.snapshots(v).unwrap();
        assert_eq!(
            snaps.len(),
            usize::from(v == pairs[0].0) + usize::from(n == 2)
        );
        if n == 2 {
            let point = snaps.last().unwrap();
            assert_eq!(point.kind, SnapshotKind::Protected);
            assert_eq!(point.id.guid, [60 + v.0 as u8; 16]);
            assert_eq!(point.cut, 2);
            assert_eq!(point.set, [50; 16]);
            let reader = p.open_snapshot(point.id).unwrap();
            saved(&mut p, &reader, b"a", f, &bytes);
        }
    }
    let mut bytes = vec![0; sentinel.len()];
    let obj = p.lookup(VolId(5), ROOT_OBJ, b"a").unwrap().unwrap();
    assert_eq!(p.read(VolId(5), obj, 0, &mut bytes), Ok(sentinel.len()));
    assert_eq!(bytes, sentinel);
    clean(&mut p, "power cut");
    drop(p);
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(p.last_commit(), n);
    clean(&mut p, "stable recovery");
}

#[test]
fn protected_four_volume_power_cuts_and_rewind() {
    use super::recovery::Window;
    let mut p = fresh();
    let mut pairs = Vec::new();
    for i in 1..=4 {
        let (v, f) = add(
            &mut p,
            i,
            if i == 1 {
                VolumeKind::Sealed
            } else {
                VolumeKind::File
            },
        );
        p.write(v, f, 0, &[i; BLOCK], S).unwrap();
        pairs.push((v, f));
    }
    let (v, f) = add(&mut p, 5, VolumeKind::Service);
    let mut sentinel = vec![0; BLOCK + 9];
    Rng::new(0x5c33).fill(&mut sentinel);
    p.write(v, f, 0, &sentinel, S).unwrap();
    let original = save(&mut p, pairs[0].0, 20);
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    p.disk_mut().start_trace();
    let cut = capture_four(&mut p, &pairs);
    p.disk_mut().acknowledge(cut.publication.unwrap());
    let steps = p.disk_mut().take_trace();
    let mut window = Window::new(1);
    let mut torn = 0;
    for i in 0..=steps.len() {
        verify_four(
            SimDisk::from_image(replay.image().to_vec()),
            &window,
            &pairs,
            original,
            &sentinel,
        );
        for seed in [0x5c33, 0x5c34] {
            verify_four(
                replay.power_cut(&mut Rng::new(seed + i as u64)),
                &window,
                &pairs,
                original,
                &sentinel,
            );
        }
        if let Some(step) = steps.get(i) {
            window.observe(step);
            replay.replay(step);
            if let Step::Write { off, .. } = step
                && *off == slot_block(MIN_POOL_BYTES / PAGE, 0, recent_pos(2)) * PAGE
            {
                for mask in 0..256 {
                    verify_four(
                        replay.cut_single_write(mask),
                        &window,
                        &pairs,
                        original,
                        &sentinel,
                    );
                    torn += 1;
                }
            }
        }
    }
    assert_eq!(torn, 256);
    std::println!(
        "set: {} steps, {} cut recoveries + {torn} sector masks",
        steps.len(),
        (steps.len() + 1) * 3
    );
    let old = p.open_snapshot(cut.members[0]).unwrap();
    let mut q = Pool::open_at(p.into_disk(), 1, Mode::ReadWrite).unwrap();
    assert_eq!(q.snapshot_stat(&old, pairs[0].1), Err(Error::NotFound));
    for &(v, _) in &pairs {
        assert!(q.snapshots(v).unwrap().iter().all(|s| s.id == original));
    }
    let r = q.open_snapshot(original).unwrap();
    saved(&mut q, &r, b"a", pairs[0].1, &[1; BLOCK]);
    q.write(pairs[0].0, pairs[0].1, 0, &[42; BLOCK], 4 * S)
        .unwrap();
    q.commit(4 * S).unwrap();
    let mut q = reopen(q);
    let r = q.open_snapshot(original).unwrap();
    saved(&mut q, &r, b"a", pairs[0].1, &[1; BLOCK]);
    clean(&mut q, "new lineage");
}

#[test]
fn unchanged_cuts_take_no_volume_reads_or_per_extent_writes() {
    for count in [1u64, 384] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        for i in 0..count {
            p.write(v, f, i * 2 * PAGE, &[i as u8; BLOCK], S).unwrap();
            if i % 24 == 23 {
                p.commit(S).unwrap();
            }
        }
        p.commit(S).unwrap();
        let blocks: Vec<u64> = p
            .vol_blocks(v)
            .unwrap()
            .into_iter()
            .chain(p.vol_data(v).unwrap())
            .flat_map(|ptr| copies(&p, &ptr))
            .collect();
        let root = p.vol(v).unwrap().disk_root;
        p.cache = crate::btree::NodeCache::new();
        p.disk_mut().start_trace();
        let a = save(&mut p, v, 10);
        let b = save(&mut p, v, 11);
        let reads = p.disk_mut().take_read_offsets();
        let steps = p.disk_mut().take_trace();
        let writes = steps
            .iter()
            .filter(|s| matches!(s, Step::Write { .. }))
            .count();
        let volume_reads = reads
            .iter()
            .filter(|off| blocks.contains(&(**off / PAGE)))
            .count();
        assert_eq!(volume_reads, 0);
        assert!(writes < 64, "per-extent work: {writes}");
        for point in [a, b] {
            let row = &p.history.catalogue.rows[&(v.0, point.number)];
            assert_eq!(Some(row.root), root);
            assert!(row.list.is_null());
        }
        std::println!(
            "two unchanged cuts over {count} extents: {volume_reads} volume reads, {writes} physical writes"
        );
        clean(&mut p, "unchanged");
    }
}

#[test]
fn list_splits_shared_subtrees_and_sparse_rewrites() {
    // Leave room for both versions and the reservations for each sparse batch.
    let mut p = Pool::format(SimDisk::new(64 << 20), &opts(0)).unwrap();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    let mut original = vec![0; 2 * PAGE as usize * 120];
    for i in 0..120 {
        let at = i * BLOCK * 2;
        let data = &mut original[at..at + BLOCK];
        data.fill(i as u8 + 1);
        p.write(v, f, at as u64, data, S).unwrap();
        if i % 20 == 19 {
            p.commit(S).unwrap();
        }
    }
    original.truncate(original.len() - BLOCK);
    let a = save(&mut p, v, 12);
    for group in 0..6 {
        for j in 0..20 {
            p.write(v, f, ((j * 6 + group) * 2 * BLOCK) as u64, &[245; BLOCK], S)
                .unwrap();
        }
        p.commit(2 * S).unwrap();
    }
    let b = save(&mut p, v, 13);
    p.unlink(v, ROOT_OBJ, b"a", 3 * S).unwrap();
    p.commit(3 * S).unwrap();
    assert!(p.has_background_work());
    for _ in 0..120 {
        if !p.has_background_work() {
            break;
        }
        p.commit(3 * S).unwrap();
    }
    assert!(!p.has_background_work());
    for point in [a, b] {
        assert!(p.history.catalogue.rows[&(v.0, point.number)].list.level > 0);
    }
    let mut q = reopen(p);
    let reader = q.open_snapshot(a).unwrap();
    saved(&mut q, &reader, b"a", f, &original);
    let reader = q.open_snapshot(b).unwrap();
    for page in original.chunks_mut(2 * BLOCK) {
        page[..BLOCK].fill(245);
    }
    saved(&mut q, &reader, b"a", f, &original);
    clean(&mut q, "split lists");
}
