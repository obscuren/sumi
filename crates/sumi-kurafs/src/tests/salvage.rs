//! Salvage reads (6K-2, recovery spec "Export and partial recovery"): a read
//! that answers verified, unreadable and hole ranges instead of failing on
//! damaged data. Unreadable ranges are clipped to the read, with whole
//! damaged units (one extent, one checksum). The read uses a good twin, but
//! queues no repair,
//! records no evidence (K-I1) and writes nothing, on any pool. Expected
//! ranges come from the file layout each test writes.
// One expected range is a list of one range here.
#![allow(clippy::single_range_in_vec_init)]
use super::{
    pool::{MIB, S, copies, opts},
    volume::ROOT,
};
use crate::{
    BIG, BLOCK, DamageKind, DamagedUnit, Disk, DiskError, Error, Mode, ObjId, ObjKind, Pool,
    ROOT_OBJ, Salvage, SnapshotId, SnapshotKind, SnapshotRequest, VolId, VolumeKind,
    btree::NodeCache,
    data::extent_key,
    format::BlockPtr,
    integrity::Cache,
    sim::{Attempt, SimDisk},
};
use core::ops::Range;
use std::{cell::RefCell, rc::Rc, vec, vec::Vec};

const PAGE: u64 = BLOCK as u64;
const WINDOW: u64 = PAGE * BIG as u64;
type P = Pool<SimDisk>;

/// A pool of 64 MiB on `disk` with one file volume that keeps two copies.
fn pool_on<D: Disk>(disk: D) -> (Pool<D>, VolId) {
    let mut p = Pool::format(disk, &opts(S)).unwrap();
    let v = p
        .create_volume("home/test", [3; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    p.commit(S).unwrap();
    let policy = p.copy_policy(v).unwrap();
    p.set_copy_policy(v, policy, 2, false, S).unwrap();
    (p, v)
}

fn pool() -> (P, VolId) {
    pool_on(SimDisk::new(64 * MIB))
}

/// `len` bytes that differ from page to page and from `seed` to `seed`.
fn body(seed: u8, len: u64) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed) ^ (i / PAGE) as u8)
        .collect()
}

/// A new file `name` with each part written at its offset.
fn file<D: Disk>(p: &mut Pool<D>, v: VolId, name: &[u8], parts: &[(u64, &[u8])]) -> ObjId {
    let o = p.create(v, ROOT_OBJ, name, ObjKind::File, ROOT, S).unwrap();
    for (off, bytes) in parts {
        p.write(v, o, *off, bytes, S).unwrap();
    }
    o
}

/// The extent of `o` that starts at file offset `off`.
fn extent<D: Disk>(p: &mut Pool<D>, v: VolId, o: ObjId, off: u64) -> BlockPtr {
    let all = p.file_extents(v, o).unwrap();
    all.into_iter().find(|(k, _)| *k == off).unwrap().1
}

/// The byte offset of copy `replica` of `ptr`.
fn copy_at<D: Disk>(p: &Pool<D>, ptr: &BlockPtr, replica: usize) -> u64 {
    copies(p, ptr)[replica] * PAGE
}

/// Flips the last byte of copy `replica` of `ptr`, so only a read of the
/// whole unit can see it.
fn smash(p: &mut P, ptr: &BlockPtr, replica: usize) {
    let at = copy_at(p, ptr, replica) + u64::from(ptr.blocks) * PAGE - 1;
    p.store.disk_mut().corrupt(at, &[1]);
}

/// The first copy of the volume's root node turns bad, and nothing of the
/// tree is cached, so the next read of the file meets it.
fn smash_metadata(p: &mut P, v: VolId) {
    let root = p.vol(v).unwrap().disk_root.unwrap();
    let at = copy_at(p, &root, 0) + 9;
    p.store.disk_mut().corrupt(at, &[1]);
    p.cache = NodeCache::new();
}

/// Everything a salvage read must leave as it was.
struct Quiet {
    pending: usize,
    refused: usize,
    epoch: u64,
    queued: usize,
    integrity: Cache,
    writes: u64,
    read_only: bool,
    observing: bool,
}

fn quiet(p: &P) -> Quiet {
    let status = p.repair_status();
    Quiet {
        pending: status.pending,
        refused: status.refused,
        epoch: p.store.repairs.epoch(),
        queued: p.store.repairs.len(),
        integrity: p.store.integrity.clone(),
        writes: p.store.disk().writes(),
        read_only: p.store.is_read_only(),
        observing: p.store.observing(),
    }
}

fn unchanged(before: &Quiet, p: &P) {
    let after = quiet(p);
    assert_eq!(
        (after.pending, after.refused, after.epoch, after.queued),
        (before.pending, before.refused, before.epoch, before.queued),
        "a salvage read touched the repair queue"
    );
    assert!(
        after.integrity == before.integrity,
        "a salvage read changed the evidence"
    );
    assert_eq!(after.writes, before.writes, "a salvage read wrote");
    assert_eq!(
        (after.read_only, after.observing),
        (before.read_only, before.observing),
        "a salvage read left the store's switches changed"
    );
}

fn unit(extent: Range<u64>, what: DamageKind) -> DamagedUnit {
    DamagedUnit {
        whole_extent: extent.end - extent.start > PAGE,
        extent,
        what,
    }
}

/// Every byte of `buf` in `range` (file offsets, `buf` read from `at`).
fn part(buf: &[u8], at: u64, range: Range<u64>) -> &[u8] {
    &buf[(range.start - at) as usize..(range.end - at) as usize]
}

#[test]
fn one_bad_copy_reads_from_its_twin_and_queues_nothing() {
    for read_error in [false, true] {
        let (mut p, v) = pool();
        let data = body(1, WINDOW);
        let o = file(&mut p, v, b"a", &[(0, &data)]);
        p.commit(2 * S).unwrap();
        let ptr = extent(&mut p, v, o, 0);
        assert_eq!(ptr.blocks, BIG);
        if read_error {
            let at = copy_at(&p, &ptr, 0);
            p.store.disk_mut().fail_reads(at + WINDOW - 1, 1);
        } else {
            smash(&mut p, &ptr, 0);
        }
        let before = quiet(&p);
        let mut buf = vec![0xaa; WINDOW as usize];
        let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
        assert_eq!(
            got,
            Salvage {
                len: WINDOW as usize,
                verified: vec![0..WINDOW],
                ..Salvage::default()
            }
        );
        assert!(buf == data);
        unchanged(&before, &p);
        // The ordinary read of the same file queues the repair.
        assert_eq!(p.read(v, o, 0, &mut buf), Ok(WINDOW as usize));
        assert_eq!(p.repair_status().pending, 1);
    }
}

#[test]
fn no_good_copy_marks_the_whole_extent() {
    let (mut p, v) = pool();
    let big = file(&mut p, v, b"big", &[(0, &body(2, WINDOW))]);
    let small_data = body(3, 2 * PAGE);
    let small = file(&mut p, v, b"small", &[(0, &small_data)]);
    p.commit(2 * S).unwrap();
    let big_ptr = extent(&mut p, v, big, 0);
    let second = extent(&mut p, v, small, PAGE);
    assert_eq!((big_ptr.blocks, second.blocks), (BIG, 1));
    for replica in 0..2 {
        smash(&mut p, &big_ptr, replica);
        smash(&mut p, &second, replica);
    }
    let before = quiet(&p);
    // One page from inside the BIG extent: one checksum covers all 32
    // blocks, so the whole extent is unverifiable, past the read too.
    let mut buf = vec![0xaa; PAGE as usize];
    let at = PAGE + 7;
    let got = p.read_salvage(v, big, at, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: PAGE as usize,
            unreadable: vec![at..at + PAGE],
            damaged: vec![unit(0..WINDOW, DamageKind::Checksum)],
            ..Salvage::default()
        }
    );
    assert!(got.damaged[0].whole_extent);
    assert!(buf.iter().all(|&b| b == 0));
    // A 1-block extent is its own unit; the file's other page still reads.
    let mut buf = vec![0xaa; 2 * PAGE as usize];
    let got = p.read_salvage(v, small, 0, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: 2 * PAGE as usize,
            verified: vec![0..PAGE],
            unreadable: vec![PAGE..2 * PAGE],
            damaged: vec![unit(PAGE..2 * PAGE, DamageKind::Checksum)],
            ..Salvage::default()
        }
    );
    assert!(!got.damaged[0].whole_extent);
    assert!(part(&buf, 0, 0..PAGE) == &small_data[..PAGE as usize]);
    assert!(part(&buf, 0, PAGE..2 * PAGE).iter().all(|&b| b == 0));
    // A device read error on every copy is unreadable, not corrupt. The
    // ordinary read fails the whole call with the disk's error instead.
    let first = extent(&mut p, v, small, 0);
    for replica in 0..2 {
        let at = copy_at(&p, &first, replica);
        p.store.disk_mut().fail_reads(at, PAGE);
    }
    let got = p.read_salvage(v, small, 0, &mut buf).unwrap();
    assert_eq!(got.unreadable, vec![0..2 * PAGE]);
    assert_eq!(
        got.damaged,
        vec![
            unit(0..PAGE, DamageKind::Unreadable),
            unit(PAGE..2 * PAGE, DamageKind::Checksum)
        ]
    );
    // A unit wholly before the read is not the read's damage.
    let got = p
        .read_salvage(v, small, PAGE, &mut buf[..PAGE as usize])
        .unwrap();
    assert_eq!(got.unreadable, vec![PAGE..2 * PAGE]);
    assert_eq!(
        got.damaged,
        vec![unit(PAGE..2 * PAGE, DamageKind::Checksum)]
    );
    unchanged(&before, &p);
    assert_eq!(
        p.read(v, small, 0, &mut buf),
        Err(Error::Disk(DiskError::Io))
    );
}

#[test]
fn mixed_ranges_span_several_extents() {
    let (mut p, v) = pool();
    let w0 = body(4, WINDOW);
    let w1 = body(5, WINDOW);
    let w2 = body(6, 2 * PAGE);
    let w3 = body(7, PAGE);
    let parts: [(u64, &[u8]); 4] = [
        (0, &w0),
        (WINDOW, &w1),
        (2 * WINDOW, &w2),
        (3 * WINDOW, &w3),
    ];
    let o = file(&mut p, v, b"m", &parts);
    p.commit(2 * S).unwrap();
    let shape: Vec<(u64, u16)> = p
        .file_extents(v, o)
        .unwrap()
        .iter()
        .map(|(k, ptr)| (*k, ptr.blocks))
        .collect();
    let (a, b) = (2 * WINDOW, 2 * WINDOW + PAGE);
    assert_eq!(
        shape,
        [(0, BIG), (WINDOW, BIG), (a, 1), (b, 1), (3 * WINDOW, 1)]
    );
    let bad_big = extent(&mut p, v, o, WINDOW);
    let bad_page = extent(&mut p, v, o, b);
    for replica in 0..2 {
        smash(&mut p, &bad_big, replica);
        smash(&mut p, &bad_page, replica);
    }
    let before = quiet(&p);
    let at = WINDOW / 2;
    let end = b + 2 * PAGE;
    let mut buf = vec![0xaa; (end - at) as usize];
    let got = p.read_salvage(v, o, at, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: (end - at) as usize,
            verified: vec![at..WINDOW, a..b],
            unreadable: vec![WINDOW..a, b..b + PAGE],
            holes: vec![b + PAGE..end],
            damaged: vec![
                unit(WINDOW..2 * WINDOW, DamageKind::Checksum),
                unit(b..b + PAGE, DamageKind::Checksum),
            ],
        }
    );
    assert!(part(&buf, at, at..WINDOW) == &w0[at as usize..]);
    assert!(part(&buf, at, a..b) == &w2[..PAGE as usize]);
    for zeros in [WINDOW..a, b..end] {
        assert!(part(&buf, at, zeros).iter().all(|&x| x == 0));
    }
    // The whole file: the rest of window 2 is a hole, window 3 reads.
    let size = 3 * WINDOW + PAGE;
    let mut buf = vec![0; size as usize];
    let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
    assert_eq!(got.verified, vec![0..WINDOW, a..b, 3 * WINDOW..size]);
    assert_eq!(got.unreadable, vec![WINDOW..a, b..b + PAGE]);
    assert_eq!(got.holes, vec![b + PAGE..3 * WINDOW]);
    assert!(part(&buf, 0, 3 * WINDOW..size) == &w3[..]);
    unchanged(&before, &p);
}

#[test]
fn inline_and_dirty_data_are_verified() {
    let (mut p, v) = pool();
    let data = body(8, 100);
    let o = file(&mut p, v, b"i", &[(0, &data)]);
    p.commit(2 * S).unwrap();
    // Growing a small file keeps its inline item: the rest is a hole.
    p.set_size(v, o, 300, 2 * S).unwrap();
    p.commit(3 * S).unwrap();
    assert_eq!(p.inline_bytes(v, o).unwrap().unwrap().len(), 100);
    let before = quiet(&p);
    let mut buf = vec![0xaa; 400];
    let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: 300,
            verified: vec![0..100],
            holes: vec![100..300],
            ..Salvage::default()
        }
    );
    assert!(buf[..100] == data[..]);
    assert!(buf[100..300].iter().all(|&b| b == 0));
    assert!(buf[300..].iter().all(|&b| b == 0xaa));
    unchanged(&before, &p);
    // Bytes written and not yet committed are what the file holds.
    let fresh = body(9, 50);
    let d = file(&mut p, v, b"d", &[(0, &fresh)]);
    let before = quiet(&p);
    let got = p.read_salvage(v, d, 0, &mut buf).unwrap();
    assert_eq!(got.verified, vec![0..50]);
    assert_eq!((got.len, got.unreadable.len(), got.holes.len()), (50, 0, 0));
    assert!(buf[..50] == fresh[..]);
    unchanged(&before, &p);
}

#[test]
fn holes_are_not_damage() {
    let (mut p, v) = pool();
    let first = body(10, PAGE);
    let later = body(11, PAGE);
    let o = file(&mut p, v, b"h", &[(0, &first), (2 * WINDOW, &later)]);
    p.set_size(v, o, 3 * WINDOW, S).unwrap();
    p.commit(2 * S).unwrap();
    let before = quiet(&p);
    let mut buf = vec![0xaa; 3 * WINDOW as usize];
    let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
    let a = 2 * WINDOW;
    assert_eq!(
        got,
        Salvage {
            len: 3 * WINDOW as usize,
            verified: vec![0..PAGE, a..a + PAGE],
            holes: vec![PAGE..a, a + PAGE..3 * WINDOW],
            ..Salvage::default()
        }
    );
    assert!(part(&buf, 0, 0..PAGE) == &first[..]);
    assert!(part(&buf, 0, a..a + PAGE) == &later[..]);
    assert!(part(&buf, 0, PAGE..a).iter().all(|&b| b == 0));
    unchanged(&before, &p);
}

#[test]
fn a_read_at_or_past_the_end_covers_only_the_file() {
    let (mut p, v) = pool();
    let data = body(12, 3 * PAGE);
    let o = file(&mut p, v, b"e", &[(0, &data)]);
    p.commit(2 * S).unwrap();
    let mut buf = vec![0xaa; 4 * PAGE as usize];
    for at in [3 * PAGE, 3 * PAGE + 1, u64::MAX] {
        assert_eq!(p.read_salvage(v, o, at, &mut buf), Ok(Salvage::default()));
    }
    assert!(buf.iter().all(|&b| b == 0xaa));
    let got = p.read_salvage(v, o, 2 * PAGE, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: PAGE as usize,
            verified: vec![2 * PAGE..3 * PAGE],
            ..Salvage::default()
        }
    );
    assert!(buf[..PAGE as usize] == data[2 * PAGE as usize..]);
    assert!(buf[PAGE as usize..].iter().all(|&b| b == 0xaa));
    assert_eq!(p.read_salvage(v, o, 0, &mut []), Ok(Salvage::default()));
}

#[test]
fn a_snapshot_reader_salvages_its_saved_cut() {
    let (mut p, v) = pool();
    let old = body(13, WINDOW);
    let o = file(&mut p, v, b"s", &[(0, &old)]);
    p.commit(2 * S).unwrap();
    let saved_ptr = extent(&mut p, v, o, 0);
    let request = SnapshotRequest {
        members: &[v],
        principal: 501,
        set: [9; 16],
        kind: SnapshotKind::Manual,
        utc_ns: Some(S),
        bucket: 0,
        label: b"",
    };
    let id = p
        .create_snapshot_set(request, 2 * S, || Ok([109; 16]))
        .unwrap()
        .members[0];
    let new = body(14, WINDOW);
    p.write(v, o, 0, &new, 3 * S).unwrap();
    p.commit(3 * S).unwrap();
    let reader = p.open_snapshot(id).unwrap();
    smash(&mut p, &saved_ptr, 0);
    let before = quiet(&p);
    let mut buf = vec![0xaa; WINDOW as usize];
    let got = p.snapshot_read_salvage(&reader, o, 0, &mut buf).unwrap();
    assert_eq!(got.verified, vec![0..WINDOW]);
    assert!(buf == old, "the saved bytes, from the twin");
    let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
    assert_eq!(got.verified, vec![0..WINDOW]);
    assert!(buf == new, "the live bytes");
    smash(&mut p, &saved_ptr, 1);
    let got = p.snapshot_read_salvage(&reader, o, 0, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: WINDOW as usize,
            unreadable: vec![0..WINDOW],
            damaged: vec![unit(0..WINDOW, DamageKind::Checksum)],
            ..Salvage::default()
        }
    );
    unchanged(&before, &p);
    // The ordinary snapshot read fails and queues both copies.
    assert!(matches!(
        p.snapshot_read(&reader, o, 0, &mut buf),
        Err(Error::Damaged(_))
    ));
    assert_ne!(p.repair_status().pending, 0);
}

#[test]
fn a_read_only_mount_that_keeps_findings_records_nothing() {
    let (mut p, v) = pool();
    let good_data = body(15, WINDOW);
    let good = file(&mut p, v, b"good", &[(0, &good_data)]);
    let bad = file(&mut p, v, b"bad", &[(0, &body(16, PAGE * 2))]);
    p.commit(2 * S).unwrap();
    let good_ptr = extent(&mut p, v, good, 0);
    let bad_ptr = extent(&mut p, v, bad, 0);
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    p.observe_read_only_mount().unwrap();
    smash(&mut p, &good_ptr, 0);
    smash(&mut p, &bad_ptr, 0);
    smash(&mut p, &bad_ptr, 1);
    smash_metadata(&mut p, v);
    let before = quiet(&p);
    let mut buf = vec![0xaa; WINDOW as usize];
    let got = p.read_salvage(v, good, 0, &mut buf).unwrap();
    assert_eq!(got.verified, vec![0..WINDOW]);
    assert!(buf == good_data);
    let got = p.read_salvage(v, bad, 0, &mut buf).unwrap();
    assert_eq!(got.verified, vec![PAGE..2 * PAGE]);
    assert_eq!(got.damaged, vec![unit(0..PAGE, DamageKind::Checksum)]);
    unchanged(&before, &p);
    assert!(p.observing_in_memory());
    // The ordinary read of the mount records what it saw.
    p.cache = NodeCache::new();
    assert_eq!(p.read(v, good, 0, &mut buf), Ok(WINDOW as usize));
    assert!(p.store.integrity != before.integrity);
}

#[test]
fn a_writable_pool_sees_only_reads() {
    let (mut p, v) = pool();
    let data = body(17, WINDOW);
    let o = file(&mut p, v, b"w", &[(0, &data)]);
    p.commit(2 * S).unwrap();
    let ptr = extent(&mut p, v, o, 0);
    smash(&mut p, &ptr, 0);
    // A bad copy of metadata too: the ordinary read would queue its repair.
    smash_metadata(&mut p, v);
    let before = quiet(&p);
    assert!(!before.read_only);
    p.store.disk_mut().start_attempts();
    let mut buf = vec![0xaa; WINDOW as usize];
    let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
    assert_eq!(got.verified, vec![0..WINDOW]);
    assert!(buf == data);
    let attempts = p.store.disk_mut().take_attempts();
    assert!(!attempts.is_empty());
    assert!(
        attempts.iter().all(|a| matches!(a, Attempt::Read(..))),
        "{attempts:?}"
    );
    unchanged(&before, &p);
    assert_eq!(p.store.disk().writes(), before.writes);
    // The ordinary read queues the data and the metadata copy.
    p.cache = NodeCache::new();
    assert_eq!(p.read(v, o, 0, &mut buf), Ok(WINDOW as usize));
    assert_eq!(p.repair_status().pending, 2);
}

/// A disk whose reads touching `lost` fail with `Gone`.
struct Losing {
    disk: SimDisk,
    lost: Rc<RefCell<Vec<Range<u64>>>>,
}

impl Disk for Losing {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let end = off + buf.len() as u64;
        if self
            .lost
            .borrow()
            .iter()
            .any(|r| r.start < end && off < r.end)
        {
            return Err(DiskError::Gone);
        }
        self.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.flush()
    }
}

#[test]
fn what_is_not_damage_stays_an_error() {
    let lost = Rc::new(RefCell::new(Vec::new()));
    let disk = Losing {
        disk: SimDisk::new(64 * MIB),
        lost: lost.clone(),
    };
    let (mut p, v) = pool_on(disk);
    let o = file(&mut p, v, b"x", &[(0, &body(18, WINDOW))]);
    p.commit(2 * S).unwrap();
    let mut buf = vec![0; PAGE as usize];
    // As the ordinary read answers: no such object or volume, a directory.
    for (vol, obj) in [(v, ObjId(999)), (VolId(99), o), (v, ROOT_OBJ)] {
        let want = p.read(vol, obj, 0, &mut buf).unwrap_err();
        assert_eq!(p.read_salvage(vol, obj, 0, &mut buf), Err(want));
    }
    assert_eq!(p.read_salvage(v, ROOT_OBJ, 0, &mut buf), Err(Error::IsDir));
    // A lost device is no damage interval: the call fails, the twin unread.
    let ptr = extent(&mut p, v, o, 0);
    let at = copy_at(&p, &ptr, 0);
    lost.borrow_mut().push(at..at + WINDOW);
    assert_eq!(
        p.read_salvage(v, o, 0, &mut buf),
        Err(Error::Disk(DiskError::Gone))
    );
    lost.borrow_mut().clear();
    // A stopped pool reads nothing.
    p.failed = true;
    assert_eq!(p.read_salvage(v, o, 0, &mut buf), Err(Error::Failed));
}

#[test]
fn a_bad_item_marks_the_span_it_could_cover() {
    let (mut p, v) = pool();
    let w0 = body(19, WINDOW);
    let w2 = body(20, PAGE);
    let o = file(&mut p, v, b"b", &[(0, &w0), (2 * WINDOW, &w2)]);
    p.set_size(v, o, 3 * WINDOW, S).unwrap();
    p.commit(2 * S).unwrap();
    let a = 2 * WINDOW;
    let page_ptr = extent(&mut p, v, o, a);
    // An item that does not decode where a BIG extent could start, one
    // where only a 1-block extent could, and a 1-block extent inside the
    // BIG one at 0.
    p.vput(v, extent_key(o, WINDOW), &[0xee; 96]).unwrap();
    p.vput(v, extent_key(o, a + 3 * PAGE), &[0xee; 96]).unwrap();
    let mut inside = [0u8; 96];
    page_ptr.encode(&mut inside);
    p.vput(v, extent_key(o, PAGE), &inside).unwrap();
    let before = quiet(&p);
    let mut buf = vec![0xaa; 3 * WINDOW as usize];
    let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: 3 * WINDOW as usize,
            verified: vec![0..PAGE, 2 * PAGE..WINDOW, a..a + PAGE],
            unreadable: vec![PAGE..2 * PAGE, WINDOW..a, a + 3 * PAGE..a + 4 * PAGE],
            holes: vec![a + PAGE..a + 3 * PAGE, a + 4 * PAGE..3 * WINDOW],
            damaged: vec![
                unit(PAGE..2 * PAGE, DamageKind::Decode),
                unit(WINDOW..a, DamageKind::Decode),
                unit(a + 3 * PAGE..a + 4 * PAGE, DamageKind::Decode),
            ],
        }
    );
    // The overlapped bytes are zeros, not the BIG extent's.
    assert!(part(&buf, 0, PAGE..2 * PAGE).iter().all(|&b| b == 0));
    assert!(part(&buf, 0, 2 * PAGE..WINDOW) == &w0[2 * PAGE as usize..]);
    unchanged(&before, &p);
    assert!(matches!(p.read(v, o, 0, &mut buf), Err(Error::Damaged(_))));
}

fn save(p: &mut P, v: VolId) -> SnapshotId {
    let request = SnapshotRequest {
        members: &[v],
        principal: 501,
        set: [8; 16],
        kind: SnapshotKind::Manual,
        utc_ns: Some(S),
        bucket: 0,
        label: b"",
    };
    p.create_snapshot_set(request, 2 * S, || Ok([108; 16]))
        .unwrap()
        .members[0]
}

#[test]
fn every_return_restores_the_store_switches() {
    let (mut p, v) = pool();
    let data = body(21, WINDOW);
    let o = file(&mut p, v, b"r", &[(0, &data)]);
    p.commit(2 * S).unwrap();
    let id = save(&mut p, v);
    // Writable (off, off); read-only as recovery opens it, without the
    // opt-in (on, off); the read-only mount that opted in (on, on).
    for (mode, opt_in) in [
        (Mode::ReadWrite, false),
        (Mode::ReadOnly, false),
        (Mode::ReadOnly, true),
    ] {
        p = Pool::open(p.into_disk(), mode).unwrap();
        if opt_in {
            p.observe_read_only_mount().unwrap();
        }
        assert_eq!(
            (p.store.is_read_only(), p.store.observing()),
            (mode == Mode::ReadOnly, opt_in)
        );
        let reader = p.open_snapshot(id).unwrap();
        let before = quiet(&p);
        let mut buf = vec![0; WINDOW as usize];
        let got = p.read_salvage(v, o, 0, &mut buf).unwrap();
        assert_eq!(got.verified, vec![0..WINDOW]);
        unchanged(&before, &p);
        assert_eq!(p.read_salvage(v, ROOT_OBJ, 0, &mut buf), Err(Error::IsDir));
        unchanged(&before, &p);
        assert_eq!(
            p.read_salvage(v, ObjId(999), 0, &mut buf),
            Err(Error::NotFound)
        );
        unchanged(&before, &p);
        let got = p.snapshot_read_salvage(&reader, o, 0, &mut buf).unwrap();
        assert_eq!(got.verified, vec![0..WINDOW]);
        assert!(buf == data);
        unchanged(&before, &p);
        assert_eq!(
            p.snapshot_read_salvage(&reader, ROOT_OBJ, 0, &mut buf),
            Err(Error::IsDir)
        );
        unchanged(&before, &p);
    }
}

#[test]
fn the_other_error_classes_follow_the_ordinary_read() {
    let (mut p, v) = pool();
    let o = file(&mut p, v, b"o", &[(0, &body(22, WINDOW))]);
    let link = file(&mut p, v, b"l", &[]);
    let mut inode = p.inode(v, link).unwrap();
    inode.kind = ObjKind::Symlink;
    p.put_inode(v, link, &inode).unwrap();
    p.commit(2 * S).unwrap();
    let mut buf = vec![0; PAGE as usize];
    // A symlink is no file.
    assert_eq!(p.read(v, link, 0, &mut buf), Err(Error::Invalid));
    assert_eq!(p.read_salvage(v, link, 0, &mut buf), Err(Error::Invalid));
    // A reader of an earlier mount is stale.
    let id = save(&mut p, v);
    let reader = p.open_snapshot(id).unwrap();
    p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(
        p.snapshot_read(&reader, o, 0, &mut buf),
        Err(Error::NotFound)
    );
    assert_eq!(
        p.snapshot_read_salvage(&reader, o, 0, &mut buf),
        Err(Error::NotFound)
    );
    // No copy of the node that holds the file's items verifies: no byte
    // can be placed, so the call fails as `read` does.
    let root = p.vol(v).unwrap().disk_root.unwrap();
    for replica in 0..2 {
        let at = copy_at(&p, &root, replica) + 9;
        p.store.disk_mut().corrupt(at, &[1]);
    }
    p.cache = NodeCache::new();
    let before = quiet(&p);
    let got = p.read_salvage(v, o, 0, &mut buf);
    assert!(matches!(got, Err(Error::Damaged(_))), "{got:?}");
    unchanged(&before, &p);
    p.cache = NodeCache::new();
    assert_eq!(got, p.read(v, o, 0, &mut buf).map(|_| Salvage::default()));
}

#[test]
fn a_corrupt_size_never_turns_damage_into_a_hole() {
    let (mut p, v) = pool();
    let o = file(&mut p, v, b"z", &[]);
    let mut inode = p.inode(v, o).unwrap();
    inode.size = u64::MAX;
    p.put_inode(v, o, &inode).unwrap();
    // Items that do not decode in the last window of the offsets: one
    // where a BIG extent could start, one past the last whole block.
    let a = u64::MAX - u64::MAX % WINDOW;
    let c = u64::MAX - 5;
    p.vput(v, extent_key(o, a), &[0xee; 96]).unwrap();
    p.vput(v, extent_key(o, c), &[0xee; 96]).unwrap();
    let before = quiet(&p);
    let mut buf = vec![0xaa; (u64::MAX - a) as usize];
    let got = p.read_salvage(v, o, a, &mut buf).unwrap();
    assert_eq!(
        got,
        Salvage {
            len: (u64::MAX - a) as usize,
            unreadable: vec![a..u64::MAX],
            damaged: vec![
                unit(a..c, DamageKind::Decode),
                unit(c..u64::MAX, DamageKind::Decode),
            ],
            ..Salvage::default()
        }
    );
    unchanged(&before, &p);
}
