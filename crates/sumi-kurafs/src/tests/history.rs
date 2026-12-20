//! Stage 5B. Build wire fixtures with the ordinary page writer. None of the
//! catalogue mutations below are available through the production Pool API.
use super::check::clean;
use super::pool::{S, allocated, allocation_matches, copies, opts, verify_kept_roots};
use super::volume::ROOT;
use crate::allocator::Purpose;
use crate::chunks::ChunkKind;
use crate::format::{history::*, *};
use crate::sim::{Rng, SimDisk};
use crate::space::{decode_pending, decode_ptr, encode_pending, encode_ptr, space_key};
use crate::volume::{Catalogue, tree_id};
use crate::{
    BIG, BLOCK, Disk, Event, MIN_POOL_BYTES, Mode, ObjId, ObjKind, OpenError, Pool, ROOT_OBJ,
    VolId, VolumeKind,
};
use std::vec;
use std::vec::Vec;

const PAGE: u64 = BLOCK as u64;
type TestPool = Pool<SimDisk>;

fn fixture(size: usize) -> (TestPool, VolId, ObjId, BlockPtr) {
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts(0)).unwrap();
    let v = p
        .create_volume("home/test", [9; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let id = p.create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, S).unwrap();
    p.write(v, id, 0, &vec![0x5c; size], S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_extents(v, id).unwrap()[0].1;
    (p, v, id, ptr)
}

fn snapshot(root: BlockPtr, cut: u64) -> Snapshot {
    Snapshot {
        volume: [9; 16],
        guid: [cut as u8; 16],
        set: [cut as u8 + 10; 16],
        cut,
        utc_ns: None,
        kind: Kind::Manual,
        bucket: 0,
        holds: 0,
        root,
        list: BlockPtr::NULL,
        drain: None,
        label: b"before".to_vec(),
    }
}

fn key(v: VolId, n: u64) -> Key {
    Key {
        obj: v.0,
        ty: TY_SNAPSHOT,
        off: n,
    }
}
fn install(p: &mut TestPool, v: VolId, rows: &[Snapshot]) {
    p.ro_compat |= HISTORY_RO;
    let mut newest = 0;
    for (n, s) in (1u64..).zip(rows) {
        let k = key(v, n);
        if s.drain.is_none() {
            newest = n;
        }
        p.pool_tree
            .insert(&mut p.cache, &mut p.store, k, &s.encode(k).unwrap())
            .unwrap();
    }
    p.vol_mut(v)
        .unwrap()
        .set_test_history(newest, rows.len() as u64 + 1);
    p.commit(3 * S).unwrap();
}

fn exact(p: &mut TestPool) {
    clean(p, "fixture");
    let before = allocated(p);
    p.rebuild_space().unwrap();
    assert_eq!(
        allocated(p),
        before,
        "physical allocations or pending changed"
    );
}

fn reject(p: &mut TestPool) {
    let before = allocated(p);
    assert!(!p.check().unwrap().is_clean());
    assert!(p.rebuild_space().is_err());
    assert_eq!(allocated(p), before);
}

#[test]
fn catalogue_wire_is_canonical_and_bounded() {
    let k = key(VolId(1), 1);
    let mut bytes = [0u8; 384];
    bytes[..4].copy_from_slice(&[1, 0, 0, 6]);
    bytes[8] = 1;
    bytes[32..48].fill(9);
    bytes[48..64].fill(1);
    bytes[64..80].fill(11);
    bytes[80] = 42;
    bytes[88..93].copy_from_slice(&[1, 0, 1, 0, 1]);
    bytes[100] = 1;
    bytes[104..136].fill(0xa1);
    bytes[320..326].copy_from_slice(b"before");
    let root = BlockPtr {
        addr: 42,
        blocks: 1,
        kind: KIND_NODE,
        level: 0,
        birth: 1,
        csum_alg: CSUM_BLAKE3,
        checksum: [0xa1; 32],
    };
    let s = snapshot(root, 1);
    assert_eq!(s.encode(k).unwrap(), bytes);
    assert_eq!(Snapshot::decode(k, &bytes), Ok(s));
    for n in 0..bytes.len() {
        assert!(Snapshot::decode(k, &bytes[..n]).is_err());
    }
    for i in [0, 1, 2, 3, 150, 272, 320, 326] {
        let mut bad = bytes;
        bad[i] = 255;
        assert!(Snapshot::decode(k, &bad).is_err(), "byte {i}");
    }
    for bad in [
        key(VolId(0), 1),
        key(VolId(1), 0),
        key(VolId(1), u64::MAX),
        Key { ty: TY_VOLUME, ..k },
    ] {
        assert!(Snapshot::decode(bad, &bytes).is_err());
    }
    let mut rng = Rng::new(0x5b);
    for _ in 0..8192 {
        let mut bad = bytes;
        let i = rng.below(384) as usize;
        bad[i] ^= rng.next_u64() as u8;
        if let Ok(row) = Snapshot::decode(k, &bad) {
            assert_eq!(row.encode(k).unwrap(), bad);
        }
    }
    let mut c = Catalogue::default();
    for n in 1..=MAX_SNAPSHOTS as u64 {
        c.add(key(VolId(1), n), &bytes).unwrap();
    }
    assert!(c.add(key(VolId(2), 1), &bytes).is_err());
}

#[test]
fn claims_bind_address_birth_and_owner() {
    let ptr = BlockPtr {
        addr: 55,
        blocks: BIG,
        kind: KIND_DATA,
        level: 0,
        birth: 5,
        csum_alg: 1,
        checksum: [43; 32],
    };
    let k = Key {
        obj: 5,
        ty: TY_RETAINED,
        off: 55,
    };
    let claim = Retained {
        owner: [7; 16],
        ptr,
        retired: 12,
    };
    let bytes = claim.encode(k).unwrap();
    assert_eq!(&bytes[..16], &[7; 16]);
    assert_eq!(bytes[16], 12);
    assert_eq!(bytes[24], 55);
    assert_eq!(Retained::decode(k, &bytes), Ok(claim));
    assert!(Retained::decode(Key { obj: 6, ..k }, &bytes).is_err());
    assert!(Retained::decode(Key { off: 56, ..k }, &bytes).is_err());
    assert!(
        Retained {
            retired: 5,
            ..claim
        }
        .encode(k)
        .is_err()
    );
    assert!(
        Retained {
            owner: [0; 16],
            ..claim
        }
        .encode(k)
        .is_err()
    );
    let ck = Key {
        obj: 0,
        ty: TY_CLONE,
        off: 55,
    };
    let shared = Shared { count: 2, ptr };
    let mut count = shared.encode(ck).unwrap();
    assert_eq!(&count[..9], &[2, 0, 0, 0, 0, 0, 0, 0, 55]);
    assert_eq!(Shared::decode(ck, &count), Ok(shared));
    for n in 0..120 {
        assert!(Retained::decode(k, &bytes[..n]).is_err());
        if n < 104 {
            assert!(Shared::decode(ck, &count[..n]).is_err());
        }
    }
    count[4] = 1;
    assert!(Shared::decode(ck, &count).is_err());
    for extent in [(u64::MAX, 1, 0), (1, 0, 0), (0, 1, 0)] {
        assert!(decode_pending(&encode_pending(&[extent])).is_err());
    }
}

#[test]
fn shared_leaf_at_two_cuts_counts_once_and_fences_writers() {
    let (mut p, v, _, _) = fixture(BLOCK);
    let root = p.vol(v).unwrap().disk_root.unwrap();
    let a = snapshot(root, 1);
    let b = snapshot(root, 2);
    install(&mut p, v, &[a.clone(), b.clone()]);
    let reached = verify_kept_roots(p.disk_mut());
    exact(&mut p);
    allocation_matches(&p, &reached, "shared across cuts");
    let mut c = Catalogue::default();
    let k = key(v, 1);
    c.add(k, &a.encode(k).unwrap()).unwrap();
    assert!(c.add(k, &a.encode(k).unwrap()).is_err());
    for bad in [
        Snapshot {
            guid: a.guid,
            ..b.clone()
        },
        Snapshot {
            set: a.set,
            ..b.clone()
        },
        Snapshot {
            volume: [6; 16],
            ..b.clone()
        },
        Snapshot {
            cut: 1,
            ..b.clone()
        },
    ] {
        let mut c = Catalogue::default();
        c.add(k, &a.encode(k).unwrap()).unwrap();
        c.add(key(v, 2), &bad.encode(key(v, 2)).unwrap()).unwrap();
        assert!(c.validate(&p.vols, 2, MIN_POOL_BYTES / PAGE).is_err());
    }
    let disk = p.into_disk();
    assert!(matches!(
        Pool::open_at(
            SimDisk::from_image(disk.image().to_vec()),
            1,
            Mode::ReadWrite
        ),
        Err(OpenError::Unsupported)
    ));
    let mut q = Pool::open(disk, Mode::ReadOnly).unwrap();
    clean(&mut q, "read-only history");
}

/// The checker already rejects a missing clone claim. Opening that view for
/// writes must reject it too, even if an older slot predates history support.
#[test]
fn writable_selection_requires_extent_ownership() {
    for flags in [0, SNAPSHOT_RO] {
        let (mut p, v, _, ptr) = fixture(BLOCK);
        let b = p
            .create(v, ROOT_OBJ, b"b", ObjKind::File, ROOT, 2 * S)
            .unwrap();
        p.set_size(v, b, PAGE, 2 * S).unwrap();
        p.vput(
            v,
            Key {
                obj: b.0,
                ty: TY_EXTENT,
                off: 0,
            },
            &encode_ptr(&ptr),
        )
        .unwrap();
        p.ro_compat = flags;
        let selected = p.commit(2 * S).unwrap();
        let root = p.vol(v).unwrap().disk_root.unwrap();
        let twin = copies(&p, &root)[0];
        for rewind in [false, true] {
            if rewind {
                p.ro_compat |= SNAPSHOT_RO;
                p.commit(3 * S).unwrap();
            }
            let image = p.disk_mut().image();
            for bad_twin in [false, true] {
                let mut disk = SimDisk::from_image(image.to_vec());
                // A good second copy permits inspection, but the first must
                // not be rewritten while deciding whether to admit the writer.
                if bad_twin {
                    disk.fail_reads(twin * PAGE, PAGE);
                }
                disk.start_trace();
                let mut reader = Pool::open_at(&mut disk, selected, Mode::ReadOnly).unwrap();
                assert_eq!(reader.ro_compat, flags);
                assert!(reader.check().unwrap().doubly_used > 0);
                drop(reader);
                let error = if rewind {
                    Pool::open_at(&mut disk, selected, Mode::ReadWrite).err()
                } else {
                    Pool::open(&mut disk, Mode::ReadWrite).err()
                };
                assert!(
                    matches!(error, Some(OpenError::Damaged(d)) if d.what == crate::DamageKind::Tree),
                    "flags={flags} rewind={rewind} bad_twin={bad_twin}: {error:?}"
                );
                assert!(
                    disk.take_trace().is_empty(),
                    "flags={flags} rewind={rewind} bad_twin={bad_twin}"
                );
                assert!(disk.image() == image);
            }
        }
    }
}

#[test]
fn valid_rewind_keeps_live_and_retired_extents_distinct() {
    for flags in [0, SNAPSHOT_RO] {
        let (mut p, v, a, ptr) = fixture(BLOCK);
        let b = p
            .create(v, ROOT_OBJ, b"b", ObjKind::File, ROOT, 2 * S)
            .unwrap();
        p.write(v, b, 0, &[0x31; BLOCK], 2 * S).unwrap();
        p.ro_compat = flags;
        let selected = p.commit(2 * S).unwrap();
        let physical = copies(&p, &ptr)[0];
        let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        assert_eq!(p.ro_compat, flags);
        p.ro_compat |= SNAPSHOT_RO;
        p.write(v, b, 0, &[0x77; BLOCK], 3 * S).unwrap();
        p.commit(3 * S).unwrap();

        let mut p = Pool::open_at(p.into_disk(), selected, Mode::ReadWrite).unwrap();
        assert_eq!(p.ro_compat, flags);
        p.unlink(v, ROOT_OBJ, b"a", 4 * S).unwrap();
        p.commit(4 * S).unwrap();
        let mut disk = p.into_disk();
        let mut buf = [0; BLOCK];
        let mut old = Pool::open_at(&mut disk, selected, Mode::ReadOnly).unwrap();
        assert_eq!(old.read(v, a, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, [0x5c; BLOCK]);
        drop(old);

        // First the retired extent is held by the old root. After the
        // commit and time windows pass only b needs its data allocation.
        for held in [true, false] {
            let reached = verify_kept_roots(&mut disk);
            let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
            allocation_matches(&p, &reached, "after rewind and unlink");
            let (used, pending) = allocated(&p);
            assert_eq!(used.contains(&physical), held);
            assert_eq!(pending.contains(&physical), held);
            assert_eq!(p.lookup(v, ROOT_OBJ, b"a"), Ok(None));
            assert_eq!(p.read(v, b, 0, &mut buf), Ok(BLOCK));
            assert_eq!(buf, [0x31; BLOCK]);
            if held {
                for n in 1..=70 {
                    p.commit(n * 10 * S).unwrap();
                }
            }
            disk = p.into_disk();
        }
    }
}

#[test]
fn clone_counts_are_per_file_and_per_view() {
    for case in [
        "valid",
        "missing",
        "extra",
        "birth",
        "checksum",
        "partial",
        "same file",
    ] {
        let (mut p, v, id, ptr) = fixture(BLOCK * usize::from(BIG));
        assert_eq!(ptr.blocks, BIG);
        let b = p
            .create(v, ROOT_OBJ, b"b", ObjKind::File, ROOT, 2 * S)
            .unwrap();
        p.set_size(v, b, u64::from(BIG) * PAGE, 2 * S).unwrap();
        let mut other = ptr;
        match case {
            "birth" => other.birth += 1,
            "checksum" => other.checksum[0] ^= 1,
            "partial" => {
                other.addr += 1;
                other.blocks = 1;
            }
            _ => {}
        }
        let (obj, off) = if case == "same file" {
            (id.0, u64::from(BIG) * PAGE)
        } else {
            (b.0, 0)
        };
        p.vput(
            v,
            Key {
                obj,
                ty: TY_EXTENT,
                off,
            },
            &encode_ptr(&other),
        )
        .unwrap();
        if !matches!(case, "missing" | "partial") {
            let k = Key {
                obj: 0,
                ty: TY_CLONE,
                off: ptr.addr,
            };
            let count = if case == "extra" { 3 } else { 2 };
            p.vput(v, k, &Shared { count, ptr }.encode(k).unwrap())
                .unwrap();
        }
        p.ro_compat |= HISTORY_RO;
        p.commit(2 * S).unwrap();
        if case == "valid" {
            let root = p.vol(v).unwrap().disk_root.unwrap();
            install(&mut p, v, &[snapshot(root, 2)]);
            let reached = verify_kept_roots(p.disk_mut());
            exact(&mut p);
            allocation_matches(&p, &reached, "shared by clone");
        } else {
            reject(&mut p);
        }
    }
}

fn write_node(p: &mut TestPool, node: Node) -> BlockPtr {
    p.store
        .write_new(
            ChunkKind::Meta,
            &node.encode().unwrap(),
            node.birth(),
            node.level(),
            KIND_NODE,
            Purpose::Normal,
        )
        .unwrap()
}

// Build a saved version with allocations distinct from every ordinary ring
// root. Its pages must survive even if every pre-catalogue slot is retired.
fn retired(case: &str) -> (TestPool, BlockPtr, BlockPtr, BlockPtr) {
    let (mut p, v, id, _) = fixture(BLOCK);
    let tree = tree_id(v.0).unwrap();
    let old = p.vol(v).unwrap().disk_root.unwrap();
    let bytes = p.store.read(&old).unwrap();
    let Node::Leaf { mut items, .. } =
        Node::decode(bytes.as_slice().try_into().unwrap(), tree).unwrap()
    else {
        panic!()
    };
    p.write(v, id, 0, &[0x97; BLOCK], 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let data = p
        .store
        .write_new(
            ChunkKind::Data,
            &[0x5c; BLOCK],
            1,
            0,
            KIND_DATA,
            Purpose::Normal,
        )
        .unwrap();
    items.iter_mut().find(|(k, _)| k.ty == TY_EXTENT).unwrap().1 = encode_ptr(&data).to_vec();
    let leaf = write_node(
        &mut p,
        Node::Leaf {
            tree,
            birth: 1,
            items,
        },
    );
    let mut s = snapshot(leaf, 1);
    let mut records = Vec::new();
    for ptr in [data, leaf] {
        if case == "missing" && ptr == data {
            continue;
        }
        let k = Key {
            obj: ptr.birth,
            ty: TY_RETAINED,
            off: ptr.addr,
        };
        let owner = if case == "foreign" { [88; 16] } else { s.guid };
        records.push((
            k,
            Retained {
                ptr,
                owner,
                retired: 2,
            }
            .encode(k)
            .unwrap()
            .to_vec(),
        ));
    }
    records.sort_by_key(|r| r.0);
    if matches!(case, "draining" | "cursor") {
        s.root = BlockPtr::NULL;
        s.drain = Some(Drain {
            operation: [42; 16],
            reserved_blocks: 1,
            cursor: (case == "cursor").then_some(records[0].0),
        });
    }
    s.list = write_node(
        &mut p,
        Node::Leaf {
            tree: DEAD_TREE,
            birth: 3,
            items: records,
        },
    );
    let list = s.list;
    install(&mut p, v, &[s]);
    (p, leaf, data, list)
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn repair_proof_denies_the_inspection_only_history_feature() {
    // These synthetic legacy rows intentionally use HISTORY_RO even for
    // valid trees. They can support diagnosis but cannot authorize repair.
    for case in ["saved", "draining"] {
        let (p, _, data, _) = retired(case);
        let mut view = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
        assert_eq!(view.verify_ownership(&data), Err(crate::Error::ReadOnly));
    }
}

#[test]
fn saved_and_draining_allocations_survive_bitmap_loss() {
    for case in ["saved", "draining"] {
        let (mut p, leaf, data, list) = retired(case);
        for n in 1..=80 {
            p.commit(10 * n * S).unwrap();
        }
        // The Stage 4 verifier visits ring trees and ordinary files only.
        // Add the three known allocations directly from the fixture writer.
        let mut reached = verify_kept_roots(p.disk_mut());
        for ptr in [leaf, data, list] {
            for at in copies(&p, &ptr) {
                assert!(reached.insert(at), "expected a history-only block");
            }
        }
        let held: Vec<u64> = [leaf, data]
            .iter()
            .flat_map(|ptr| copies(&p, ptr))
            .collect();
        assert_eq!(held.len(), 3);
        let (used, pending) = allocated(&p);
        assert!(
            held.iter()
                .all(|b| used.contains(b) && !pending.contains(b))
        );
        let index = data.addr / p.store.chunks().chunk_blocks();
        let value = p
            .pool_tree
            .get(&mut p.cache, &mut p.store, &space_key(index, 0))
            .unwrap()
            .unwrap();
        let page = decode_ptr(&value).unwrap();
        for at in copies(&p, &page) {
            p.disk_mut().corrupt(at * PAGE, &[1]);
        }
        // Both replicas of the on-disk bitmap are gone. Also force a
        // missing bit in memory so leaving the old bitmap in place fails.
        assert!(!p.flip_bit(data.addr).unwrap());
        assert!(p.check().unwrap().doubly_used > 0);
        p.rebuild_space().unwrap();
        allocation_matches(&p, &reached, case);
        let last = p.last_commit();
        super::check::check_rebuilt(&mut p, page, last, case);
        let mut q = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
        super::check::check_rebuilt(&mut q, page, last, "read-only, missing data bitmap");
    }
}

#[test]
fn lists_cannot_hide_missing_ownership_or_skip_a_remaining_key() {
    for case in ["missing", "foreign", "cursor"] {
        let (mut p, _, _, _) = retired(case);
        reject(&mut p);
    }
}

#[test]
fn saved_roots_must_match_tree_birth_and_ancestry() {
    for case in ["wrong tree", "wrong birth", "loop"] {
        let (mut p, v, _, _) = fixture(BLOCK);
        let tree = tree_id(v.0).unwrap();
        let mut root = write_node(
            &mut p,
            Node::Leaf {
                tree: tree + u64::from(case == "wrong tree"),
                birth: 1,
                items: vec![],
            },
        );
        if case == "wrong birth" {
            root.birth = 2;
        }
        if case == "loop" {
            // Parent bytes checksum correctly. Its child points straight
            // back to the same address via a stale pointer.
            let node = Node::Interior {
                tree,
                birth: 1,
                level: 1,
                items: vec![(
                    Key {
                        obj: 0,
                        ty: 0,
                        off: 0,
                    },
                    root,
                )],
            };
            let bytes = node.encode().unwrap();
            for at in copies(&p, &root) {
                p.disk_mut().write(at * PAGE, &bytes).unwrap();
            }
            root.level = 1;
            root.checksum = *blake3::hash(&bytes).as_bytes();
        }
        install(&mut p, v, &[snapshot(root, 2)]);
        let report = p.check().unwrap();
        if case == "loop" {
            assert!(report.doubly_used > 0);
        } else {
            assert!(
                report
                    .damaged
                    .iter()
                    .any(|d| d.volume.ends_with("@1") && d.what == crate::DamageKind::Tree)
            );
        }
        reject(&mut p);
    }
}

#[test]
fn no_reference_can_come_from_a_future_commit() {
    let (mut p, v, obj, mut ptr) = fixture(BLOCK);
    ptr.birth = 3;
    p.vput(
        v,
        Key {
            obj: obj.0,
            ty: TY_EXTENT,
            off: 0,
        },
        &encode_ptr(&ptr),
    )
    .unwrap();
    p.commit(2 * S).unwrap();
    reject(&mut p);
}

#[test]
fn one_good_metadata_twin_suffices_for_sharing() {
    let (mut p, v, _, _) = fixture(BLOCK);
    let root = p.vol(v).unwrap().disk_root.unwrap();
    install(&mut p, v, &[snapshot(root, 1)]);
    let at = copies(&p, &root)[0];
    p.disk_mut().corrupt(at * PAGE, &[1]);
    if STAGE6 {
        let before = allocated(&p);
        let writes = p.disk_mut().writes();
        for _ in 0..2 {
            let report = p.check().unwrap();
            assert!(!report.is_clean());
            assert!(report.repaired.is_empty() && report.damaged.is_empty());
            assert_eq!(report.replica_faults.len(), 1);
            assert_eq!(report.replica_faults[0].pointer, root);
            assert_eq!(report.replica_faults[0].fault.physical, at);
            assert_eq!(p.disk_mut().writes(), writes);
        }
        p.rebuild_space().unwrap();
        assert_eq!(allocated(&p), before);
        return;
    }
    assert!(clean(&mut p, "twin").repaired.contains(&root.addr));
    assert!(clean(&mut p, "healed").repaired.is_empty());
    exact(&mut p);
}

#[test]
fn no_reuse_if_a_bitmap_is_lost_with_a_leaf_or_ring_position() {
    for blind in [false, true] {
        let (mut p, v, _, data) = fixture(BLOCK);
        let cb = p.store.chunks().chunk_blocks();
        let chunk = data.addr / cb;
        let item = p
            .pool_tree
            .get(&mut p.cache, &mut p.store, &space_key(chunk, 0))
            .unwrap()
            .unwrap();
        for at in copies(&p, &decode_ptr(&item).unwrap()) {
            p.disk_mut().corrupt(at * PAGE, &[1]);
        }
        if blind {
            for copy in 0..2 {
                let b = crate::ring::slot_block(MIN_POOL_BYTES / PAGE, copy, 50);
                p.disk_mut().fail_reads(b * PAGE, PAGE);
            }
        } else {
            for at in copies(&p, &p.vol(v).unwrap().disk_root.unwrap()) {
                p.disk_mut().corrupt(at * PAGE, &[1]);
            }
        }
        if STAGE6 {
            super::pool::assert_ownership_refused(p.disk_mut());
            continue;
        }
        let mut q = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
        assert!(q.take_events().contains(&Event::SpaceHeld { chunk }));
        assert!(q.rebuild_space().is_err());
        assert!(
            q.store
                .space()
                .bitmap(chunk)
                .unwrap()
                .iter()
                .all(|b| *b == 255)
        );
        let other = q
            .create_volume("other", [8; 16], VolumeKind::File, ROOT, 2 * S)
            .unwrap();
        let b = q
            .create(other, ROOT_OBJ, b"b", ObjKind::File, ROOT, 2 * S)
            .unwrap();
        q.write(other, b, 0, &[12; BLOCK], 2 * S).unwrap();
        q.commit(2 * S).unwrap();
        assert_ne!(q.file_extents(other, b).unwrap()[0].1.addr / cb, chunk);
    }
}

#[test]
fn removed_volume_cursor_must_be_a_child_boundary_before_resume() {
    let (mut p, v, _, _) = fixture(BLOCK);
    p.remove_volume(v).unwrap();
    let k = Key {
        obj: v.0,
        ty: TY_DEAD_VOLUME,
        off: 0,
    };
    let mut row = p
        .pool_tree
        .get(&mut p.cache, &mut p.store, &k)
        .unwrap()
        .unwrap();
    // A one-leaf tree has no child separator at which a drain could pause.
    row[104] = 17;
    p.pool_tree
        .insert(&mut p.cache, &mut p.store, k, &row)
        .unwrap();
    p.commit(2 * S).unwrap();
    reject(&mut p);
    assert!(matches!(
        Pool::open(p.into_disk(), Mode::ReadWrite),
        Err(OpenError::Damaged(_))
    ));
}

#[test]
fn another_volume_cannot_claim_a_file_extent() {
    let (mut p, _, _, ptr) = fixture(BLOCK);
    let b = p
        .create_volume("other", [8; 16], VolumeKind::File, ROOT, 2 * S)
        .unwrap();
    let o = p
        .create(b, ROOT_OBJ, b"b", ObjKind::File, ROOT, 2 * S)
        .unwrap();
    p.set_size(b, o, PAGE, 2 * S).unwrap();
    p.vput(
        b,
        Key {
            obj: o.0,
            ty: TY_EXTENT,
            off: 0,
        },
        &encode_ptr(&ptr),
    )
    .unwrap();
    p.commit(2 * S).unwrap();
    reject(&mut p);
}

#[test]
fn both_clear_fences_are_required_even_for_rewind() {
    let (p, _, _, _) = fixture(BLOCK);
    let disk = p.into_disk();
    let n = MIN_POOL_BYTES / PAGE;
    let [a, b] = fence_blocks(n);
    for block in [a, b] {
        for mode in [Mode::ReadOnly, Mode::ReadWrite] {
            let mut d = SimDisk::from_image(disk.image().to_vec());
            d.write(block * PAGE, &clear_fence([44; 16], block))
                .unwrap();
            assert!(matches!(
                Pool::open_at(d, 0, mode),
                Err(OpenError::Damaged(_))
            ));
            let mut d = SimDisk::from_image(disk.image().to_vec());
            d.corrupt(block * PAGE + PAGE - 1, &[1]);
            assert!(matches!(Pool::open(d, mode), Err(OpenError::Damaged(_))));
        }
    }
}
