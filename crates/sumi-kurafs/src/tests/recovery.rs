//! Client-visible recovery, independent of the checker. A perfectly valid pool can
//! be missing an acknowledged transaction. Model the namespace and contents from the
//! requests, and constrain which whole state is legal from the observed I/O and replies.

use super::check::clean;
use super::pool::{S, allocated, allocation_matches, opts, verify_kept_roots};
use crate::format::Slot;
use crate::ring::{COPIES, recent_pos, slot_block};
use crate::sim::{Rng, SimDisk, Step};
use crate::{
    BLOCK, Disk, DiskError, Error, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Owner, Pool, ROOT_OBJ,
    SECTOR, VolId, VolumeKind,
};
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::vec;
use std::vec::Vec;

const USER: Owner = Owner {
    uid: 501,
    gid: 17,
    mode: 0o640,
};
const VOL: VolId = VolId(1);
const SEED: u64 = 0x513b_6d92;
const PAGE: u64 = BLOCK as u64;
type Files = BTreeMap<&'static [u8], (ObjId, Vec<u8>)>;

/// The file IDs are part of the observed create replies. Don't learn any expected
/// bytes, names, attributes or durability from reading the disk under test.
fn create<D: Disk>(p: &mut Pool<D>, name: &[u8], bytes: &[u8], when: u64) -> ObjId {
    let o = p
        .create(VOL, ROOT_OBJ, name, ObjKind::File, USER, when)
        .unwrap();
    assert_eq!(p.write(VOL, o, 0, bytes, when), Ok(bytes.len()));
    o
}

fn fixture() -> (Pool<SimDisk>, Files) {
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts(0)).unwrap();
    assert_eq!(
        p.create_volume(
            "home/test",
            [9; 16],
            VolumeKind::File,
            Owner {
                mode: 0o750,
                ..USER
            },
            S
        ),
        Ok(VOL)
    );
    let mut sentinel = vec![0; BLOCK + 19];
    Rng::new(SEED).fill(&mut sentinel);
    let mut files = Files::new();
    for (name, data) in [
        (b"sentinel".as_slice(), sentinel),
        (b"document", vec![0xaa; BLOCK * 2 + 1]),
        (b"discard", vec![0xbb; BLOCK]),
    ] {
        files.insert(name, (create(&mut p, name, &data, S), data));
    }
    assert_eq!(p.commit(S), Ok(1));
    (p, files)
}

fn edit(p: &mut Pool<SimDisk>, old: &Files) -> Files {
    let mut next = old.clone();
    let (id, bytes) = next.get_mut(b"document".as_slice()).unwrap();
    // Two changes to the same dirty page, extending across a block boundary.
    assert_eq!(p.write(VOL, *id, PAGE - 2, b"abcd", 2 * S), Ok(4));
    assert_eq!(p.write(VOL, *id, PAGE, b"ef", 2 * S), Ok(2));
    bytes[BLOCK - 2..BLOCK + 2].copy_from_slice(b"abef");
    let id = create(p, b"draft", b"v2", 2 * S);
    assert_eq!(p.write(VOL, id, PAGE * 3, b"end", 2 * S), Ok(3));
    let mut draft = b"v2".to_vec();
    draft.resize(BLOCK * 3, 0);
    draft.extend_from_slice(b"end");
    next.insert(b"draft", (id, draft));
    next
}

fn replace(p: &mut Pool<SimDisk>, old: &Files) -> Files {
    let mut next = old.clone();
    p.rename(VOL, ROOT_OBJ, b"draft", ROOT_OBJ, b"document", 3 * S)
        .unwrap();
    p.unlink(VOL, ROOT_OBJ, b"discard", 3 * S).unwrap();
    let (id, mut bytes) = next.remove(b"draft".as_slice()).unwrap();
    p.set_size(VOL, id, 2, 3 * S).unwrap();
    p.set_size(VOL, id, PAGE + 1, 3 * S).unwrap();
    bytes.truncate(2);
    bytes.resize(BLOCK + 1, 0);
    next.remove(b"discard".as_slice());
    next.insert(b"document", (id, bytes));
    next
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Mismatch {
    Identity,
    Namespace,
    Stat(ObjId),
    Bytes(ObjId),
    OutsideWindow(u64),
    Reusable(u64),
}

fn matches<D: Disk>(p: &mut Pool<D>, want: &Files) -> Result<(), Mismatch> {
    let vols = p.volumes().unwrap();
    if p.uuid() != opts(0).pool_uuid
        || vols.len() != 1
        || vols[0].uuid != [9; 16]
        || vols[0].kind != VolumeKind::File
        || p.volume("home/test") != Ok(Some(VOL))
    {
        return Err(Mismatch::Identity);
    }
    let listing = p.read_dir(VOL, ROOT_OBJ, 0, want.len() + 1).unwrap();
    if listing.next.is_some() || listing.entries.len() != want.len() {
        return Err(Mismatch::Namespace);
    }
    for (&name, (id, bytes)) in want {
        if p.lookup(VOL, ROOT_OBJ, name) != Ok(Some(*id))
            || !listing
                .entries
                .iter()
                .any(|e| e.name == name && e.obj == *id && e.kind == ObjKind::File)
        {
            return Err(Mismatch::Namespace);
        }
        let st = p.stat(VOL, *id).unwrap();
        if (st.kind, st.uid, st.gid, st.mode, st.size)
            != (
                ObjKind::File,
                USER.uid,
                USER.gid,
                USER.mode,
                bytes.len() as u64,
            )
        {
            return Err(Mismatch::Stat(*id));
        }
        let mut got = vec![0xee; bytes.len() + 1];
        if p.read(VOL, *id, 0, &mut got) != Ok(bytes.len()) || got[..bytes.len()] != bytes[..] {
            return Err(Mismatch::Bytes(*id));
        }
    }
    Ok(())
}

fn protected<D: Disk>(p: &Pool<D>, required: &BTreeSet<u64>) -> Result<(), Mismatch> {
    let (used, _) = allocated(p);
    match required.difference(&used).next() {
        Some(&block) => Err(Mismatch::Reusable(block)),
        None => Ok(()),
    }
}

/// For these short runs recent slots never wrap and no timed slot is due.
/// A write can publish an unacknowledged root. A successful slot flush makes
/// that root mandatory even if the caller never received its reply.
pub(super) struct Window {
    durable: u64,
    possible: u64,
    acknowledged: u64,
}

impl Window {
    pub(super) fn new(base: u64) -> Self {
        Self {
            durable: base,
            possible: base,
            acknowledged: base,
        }
    }

    pub(super) fn observe(&mut self, step: &Step) {
        match step {
            Step::Write { off, bytes } => {
                let next = self.durable + 1;
                if (0..COPIES).any(|copy| {
                    *off == PAGE * slot_block(MIN_POOL_BYTES / PAGE, copy, recent_pos(next))
                }) {
                    assert_eq!(
                        Slot::decode(bytes.as_slice().try_into().unwrap())
                            .unwrap()
                            .commit,
                        next
                    );
                    self.possible = next;
                }
            }
            Step::Flush => self.durable = self.possible,
            Step::Acknowledged(n) => {
                assert_eq!(*n, self.durable, "reply without durable publication");
                self.acknowledged = *n;
            }
        }
    }

    pub(super) fn check(&self, n: u64) -> Result<(), Mismatch> {
        if n < self.acknowledged || !(self.durable..=self.possible).contains(&n) {
            return Err(Mismatch::OutsideWindow(n));
        }
        Ok(())
    }
}

struct Scenario {
    initial: Vec<u8>,
    steps: Vec<Step>,
    states: BTreeMap<u64, Files>,
}

fn record() -> Scenario {
    let (mut p, one) = fixture();
    let initial = p.disk_mut().image().to_vec();
    p.disk_mut().start_trace();
    let two = edit(&mut p, &one);
    assert_eq!(p.commit(2 * S), Ok(2));
    p.disk_mut().acknowledge(2);
    let three = replace(&mut p, &two);
    assert_eq!(p.commit(3 * S), Ok(3));
    p.disk_mut().acknowledge(3);
    let steps = p.disk_mut().take_trace();
    Scenario {
        initial,
        steps,
        states: BTreeMap::from([(1, one), (2, two), (3, three)]),
    }
}

impl Scenario {
    fn verify(&self, mut disk: SimDisk, window: &Window, what: &str) {
        let n = {
            let mut p =
                Pool::open(&mut disk, Mode::ReadOnly).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            let n = p.last_commit();
            assert_eq!(window.check(n), Ok(()), "{what}");
            assert_eq!(
                matches(&mut p, &self.states[&n]),
                Ok(()),
                "{what}, root {n}"
            );
            assert!(clean(&mut p, what).repaired.is_empty());
            n
        };
        // Require every earlier root still in this short scenario. Asking only
        // which roots the disk currently lists could miss a lost recovery point.
        for c in 1..n {
            let mut old = Pool::open_at(&mut disk, c, Mode::ReadOnly).unwrap();
            assert_eq!(
                matches(&mut old, &self.states[&c]),
                Ok(()),
                "{what}, prior {c}"
            );
        }
        let reached = verify_kept_roots(&mut disk);
        let mut p = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
        assert_eq!(protected(&p, &reached), Ok(()), "{what}");
        allocation_matches(&p, &reached, what);
        // Force new allocations on the recovered pool, then recheck the
        // original bytes and the new state on another open.
        let mut after = self.states[&n].clone();
        let data = vec![0x5a; BLOCK * 4];
        after.insert(b"after", (create(&mut p, b"after", &data, 4 * S), data));
        assert_eq!(p.commit(4 * S), Ok(n + 1));
        drop(p);
        let mut again = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
        assert_eq!(matches(&mut again, &after), Ok(()), "{what}, after reuse");
        assert!(clean(&mut again, what).repaired.is_empty());
    }
}

#[test]
fn replay_every_write_flush_and_reply() {
    let run = record();
    let mut cache = SimDisk::from_image(run.initial.clone());
    let mut window = Window::new(1);
    let mut lost = 0;
    let mut bytes = 0;
    let mut writes = 0;
    let mut flushes = 0;
    // Boundary 0 precedes the first I/O. Every other boundary is both
    // after step i and before step i+1, including the two lost replies.
    for i in 0..=run.steps.len() {
        if i > 0 {
            let step = &run.steps[i - 1];
            cache.replay(step);
            window.observe(step);
            match step {
                Step::Write { bytes: data, .. } => {
                    writes += 1;
                    bytes += data.len();
                }
                Step::Flush => {
                    flushes += 1;
                    if window.durable > window.acknowledged {
                        lost += 1;
                    }
                }
                Step::Acknowledged(_) => {}
            }
        }
        run.verify(
            SimDisk::from_image(cache.image().to_vec()),
            &window,
            &format!("boundary {i}, drop cache"),
        );
        for seed in [SEED, SEED + 1] {
            run.verify(
                cache.power_cut(&mut Rng::new(seed)),
                &window,
                &format!("boundary {i}, seed {seed}"),
            );
        }
    }
    assert_eq!(lost, 2);
    assert_eq!(window.acknowledged, 3);
    std::println!(
        "replayed {} boundaries, {writes} writes ({bytes} bytes), {flushes} flushes, {lost} lost replies",
        run.steps.len() + 1
    );
}

#[test]
fn stale_but_clean_root_fails_the_acknowledgement_model() {
    let run = record();
    let mut stale = Pool::open(SimDisk::from_image(run.initial), Mode::ReadOnly).unwrap();
    clean(&mut stale, "old disk passes a complete check");
    let mut observed = Window::new(1);
    for step in &run.steps {
        observed.observe(step);
        if matches!(step, Step::Acknowledged(2)) {
            break;
        }
    }
    assert_eq!(
        observed.check(stale.last_commit()),
        Err(Mismatch::OutsideWindow(1))
    );
    assert_eq!(
        matches(&mut stale, &run.states[&2]),
        Err(Mismatch::Namespace)
    );
}

#[test]
fn a_consistent_unexpected_unlink_and_a_byte_change_are_detected() {
    let (mut p, want) = fixture();
    let id = want[b"document".as_slice()].0;
    p.write(VOL, id, 0, b"x", 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    clean(&mut p, "valid overwrite");
    assert_eq!(matches(&mut p, &want), Err(Mismatch::Bytes(id)));
    p.unlink(VOL, ROOT_OBJ, b"sentinel", 3 * S).unwrap();
    p.commit(3 * S).unwrap();
    clean(&mut p, "valid unlink");
    assert_eq!(matches(&mut p, &want), Err(Mismatch::Namespace));
}

#[test]
fn a_live_block_mistakenly_returned_to_the_allocator_is_detected() {
    let (p, want) = fixture();
    let mut disk = p.into_disk();
    let reached = verify_kept_roots(&mut disk);
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(protected(&p, &reached), Ok(()));
    let id = want[b"sentinel".as_slice()].0;
    let extent = p.file_extents(VOL, id).unwrap()[0].1;
    let at = super::pool::copies(&p, &extent)[0];
    // Deliberately break ownership in this in-memory allocator only.
    p.store
        .space_mut()
        .free_now(extent.addr, extent.blocks)
        .unwrap();
    assert_eq!(protected(&p, &reached), Err(Mismatch::Reusable(at)));
}

#[test]
fn failed_flush_never_creates_a_reply_or_a_partial_state() {
    for skip in [0, 1] {
        let (mut p, one) = fixture();
        p.disk_mut().start_trace();
        let two = edit(&mut p, &one);
        p.disk_mut().fail_flush_after(skip);
        assert_eq!(p.commit(2 * S), Err(Error::Disk(DiskError::Io)));
        assert!(p.is_failed());
        let mut disk = p.into_disk();
        let steps = disk.take_trace();
        assert_eq!(
            steps.iter().filter(|s| **s == Step::Flush).count() as u64,
            skip
        );
        let mut window = Window::new(1);
        for step in &steps {
            window.observe(step);
        }
        assert_eq!(window.acknowledged, 1);
        let mut seen = BTreeSet::new();
        for seed in 1..=12 {
            let mut cut = Pool::open(disk.power_cut(&mut Rng::new(seed)), Mode::ReadOnly).unwrap();
            let n = cut.last_commit();
            seen.insert(n);
            assert_eq!(window.check(n), Ok(()));
            assert_eq!(matches(&mut cut, if n == 1 { &one } else { &two }), Ok(()));
            clean(&mut cut, "failed flush");
        }
        assert_eq!(seen.contains(&2), skip == 1);
    }
}

#[test]
fn all_sector_subsets_of_a_single_slot_write() {
    let run = record();
    let mut cache = SimDisk::from_image(run.initial.clone());
    let mut window = Window::new(1);
    for step in &run.steps {
        cache.replay(step);
        window.observe(step);
        if window.possible != window.durable {
            break;
        }
    }
    assert_eq!((window.durable, window.possible), (1, 2));
    let mut seen = BTreeSet::new();
    for mask in 0..(1 << (BLOCK / SECTOR)) {
        let mut p = Pool::open(cache.cut_single_write(mask), Mode::ReadOnly).unwrap();
        let n = p.last_commit();
        if mask == 0 {
            assert_eq!(n, 1);
        } else if mask == (1 << (BLOCK / SECTOR)) - 1 {
            assert_eq!(n, 2, "one intact published slot must suffice");
        }
        assert_eq!(window.check(n), Ok(()), "mask {mask:#x}");
        assert_eq!(matches(&mut p, &run.states[&n]), Ok(()), "mask {mask:#x}");
        clean(&mut p, &format!("mask {mask:#x}"));
        seen.insert(n);
    }
    assert_eq!(seen, BTreeSet::from([1, 2]));
}

/// Crash once the retirement is durable but the zeroes are not, then again at
/// every write and flush during recovery. Check physical copies before any new allocation.
#[test]
fn crash_during_service_wipe_recovery() {
    let mut p = Pool::format(SimDisk::new(MIN_POOL_BYTES), &opts(0)).unwrap();
    let v = p
        .create_volume("service/test", [8; 16], VolumeKind::Service, USER, S)
        .unwrap();
    assert_eq!(v, VOL);
    let id = create(&mut p, b"secret", &[0x5c; BLOCK], S);
    assert_eq!(p.commit(10 * S), Ok(1));
    let mut stale = p.vol_blocks(v).unwrap();
    stale.extend(p.vol_data(v).unwrap());
    let mut physical = BTreeSet::new();
    for ptr in &stale {
        for at in super::pool::copies(&p, ptr) {
            physical.extend(at..at + u64::from(ptr.blocks));
        }
    }
    assert!(physical.len() >= 3);
    p.write(v, id, 0, &[0x79; BLOCK], 11 * S).unwrap();
    for n in 2..=64 {
        assert_eq!(p.commit(n * 10 * S), Ok(n));
    }
    // An idle commit writes the slot and flushes once before wiping.
    p.disk_mut().fail_flush_after(1);
    assert_eq!(p.commit(650 * S), Ok(65));
    assert!(stale.iter().all(|e| p.store.space().wipes(e.addr)));
    let image = p.disk_mut().image().to_vec();
    drop(p);
    for &block in &physical {
        assert!(
            image[block as usize * BLOCK..(block as usize + 1) * BLOCK]
                .iter()
                .any(|b| *b != 0)
        );
    }
    let mut initial = SimDisk::from_image(image.clone());
    initial.start_trace();
    let mut recovered = Pool::open(initial, Mode::ReadWrite).unwrap();
    let steps = recovered.disk_mut().take_trace();
    assert!(matches!(steps.last(), Some(Step::Flush)));
    let mut replay = SimDisk::from_image(image);
    for i in 0..=steps.len() {
        if i > 0 {
            replay.replay(&steps[i - 1]);
        }
        for cut in [
            SimDisk::from_image(replay.image().to_vec()),
            replay.power_cut(&mut Rng::new(SEED + i as u64)),
        ] {
            let mut p = Pool::open(cut, Mode::ReadWrite).unwrap();
            let (used, _) = allocated(&p);
            for &block in &physical {
                let at = block as usize * BLOCK;
                assert!(!used.contains(&block), "still held after recovery at {i}");
                assert!(
                    p.disk_mut().image()[at..at + BLOCK].iter().all(|b| *b == 0),
                    "unwiped block {block} at {i}"
                );
            }
            let mut data = [0; BLOCK];
            assert_eq!(p.read(v, id, 0, &mut data), Ok(BLOCK));
            assert_eq!(data, [0x79; BLOCK]);
            clean(&mut p, "second wipe recovery");
        }
    }
}

#[test]
fn normal_overwrites_across_keep_expiry() {
    let (mut p, mut want) = fixture();
    let id = want[b"document".as_slice()].0;
    let original = p.file_extents(VOL, id).unwrap()[0].1;
    let mut reused = None;
    let mut written = 0;
    let mut rng = Rng::new(SEED);
    let mut bytes = [0; BLOCK];
    let mut history = BTreeMap::from([(1, want.clone())]);
    for n in 2..=129 {
        rng.fill(&mut bytes);
        p.disk_mut().start_trace();
        assert_eq!(p.write(VOL, id, 0, &bytes, n * 10 * S), Ok(BLOCK));
        assert_eq!(p.commit(n * 10 * S), Ok(n));
        for step in p.disk_mut().take_trace() {
            if let Step::Write { bytes, .. } = step {
                written += bytes.len();
            }
        }
        let current = p.file_extents(VOL, id).unwrap()[0].1;
        if original.addr == current.addr {
            assert!(n > 65, "reused while commit 1 is still kept");
            reused.get_or_insert(n);
        }
        want.get_mut(b"document".as_slice()).unwrap().1[..BLOCK].copy_from_slice(&bytes);
        history.insert(n, want.clone());
        if n == 64 || n == 65 || n == 129 {
            let kept = p.kept_roots();
            let mut disk = p.into_disk();
            let reached = verify_kept_roots(&mut disk);
            for root in kept {
                if root.commit > 0 {
                    let mut view = Pool::open_at(&mut disk, root.commit, Mode::ReadOnly).unwrap();
                    assert_eq!(
                        matches(&mut view, &history[&root.commit]),
                        Ok(()),
                        "retained root {}",
                        root.commit
                    );
                }
            }
            p = Pool::open(disk, Mode::ReadWrite).unwrap();
            allocation_matches(&p, &reached, "overwrites");
            assert_eq!(matches(&mut p, &want), Ok(()));
            clean(&mut p, "overwrites");
        }
    }
    assert!(reused.is_some(), "exercise real address reuse");
    std::println!(
        "128 x {BLOCK} byte overwrites, {written} physical bytes, first reuse {reused:?}"
    );
}
