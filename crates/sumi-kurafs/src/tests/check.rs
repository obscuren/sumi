//! The check (Task 9): every block of every kept root verified, every copy of the metadata;
//! damage named by volume and path; the allocation compared with what the kept roots and the
//! pending lists need; free space a cache that is rebuilt from the trees.

use super::pool::{MIB, S, allocation_matches, copies, opts, tkey, verify_kept_roots};
use super::volume::ROOT;
use crate::allocator::{COMMIT_RESERVE, Kinds, Need};
use crate::chunks::ChunkKind;
use crate::format::{BlockPtr, KIND_BITMAP, KIND_DATA, KIND_NODE, Key, Node, TY_INODE};
use crate::pool::Pool;
use crate::sim::{Rng, SimDisk};
use crate::space::{decode_ptr, pages, space_key};
use crate::{
    BIG, BLOCK, CheckReport, DamageKind, DamagedItem, Disk, Error, Event, Mode, ObjId, ObjKind,
    ROOT_OBJ, VolId, VolumeKind,
};
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

const PAGE: u64 = BLOCK as u64;

/// A short account of a report, for assertion messages.
fn summary(r: &CheckReport) -> String {
    format!(
        "verified {}, repaired {:?}, damaged {:?}{}, free {} recorded / {} recomputed, leaked {}, \
         doubly used {}",
        r.blocks_verified,
        &r.repaired[..r.repaired.len().min(8)],
        &r.damaged[..r.damaged.len().min(4)],
        if r.damaged.len() > 4 { " ..." } else { "" },
        r.free_recorded,
        r.free_recomputed,
        r.leaked,
        r.doubly_used
    )
}

/// The check's report, which must be clean.
pub(super) fn clean<D: Disk>(p: &mut Pool<D>, what: &str) -> CheckReport {
    let r = p.check().unwrap_or_else(|e| panic!("{what}: {e:?}"));
    assert!(r.is_clean(), "{what}: {}", summary(&r));
    r
}

fn reopen(p: Pool<SimDisk>, mode: Mode) -> Pool<SimDisk> {
    Pool::open(p.into_disk(), mode).unwrap()
}

/// Non-zero bytes that differ from one `seed` to the next.
fn body(seed: u64, len: u64) -> Vec<u8> {
    (0..len)
        .map(|i| ((i as u8).wrapping_mul(31) ^ seed as u8) | 1)
        .collect()
}

fn contents(p: &mut Pool<SimDisk>, v: VolId, o: ObjId) -> Result<Vec<u8>, Error> {
    let size = p.stat(v, o)?.size as usize;
    let mut buf = vec![0xEE; size];
    let n = p.read(v, o, 0, &mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

/// Flips a bit of each byte of block `at` (a pool block) as the disk shows it.
fn smash(p: &mut Pool<SimDisk>, at: u64) {
    p.disk_mut().corrupt(at * PAGE + 100, &[0x5A; 16]);
}

/// Random operations over up to three volumes (file and service), removed and made again, with
/// a dead volume's walk spread over many commits (6 blocks a commit): the check is clean after
/// every commit and every reopen, and agrees with the tests' own walk of every kept root.
/// Commits 2 s apart: the 64 recent roots span 128 s, the timed ones the five minutes, so the
/// roots between them are gone while what they released is still pending (only the pending
/// lists hold it).
fn busy_run(ops: u64, seed: u64) {
    let mut rng = Rng::new(seed);
    let mut p = Pool::format(SimDisk::new(128 * MIB), &opts(0)).unwrap();
    p.set_free_budget(6);
    // Per volume: its id, its directories, its files (object, directory, name).
    type Named = Vec<(ObjId, ObjId, Vec<u8>)>;
    let mut vols: Vec<(VolId, Vec<ObjId>, Named)> = Vec::new();
    let mut made = 0u64;
    let mut t = S;
    let mut commits = 0u64;
    let mut removed = 0u64;
    for op in 0..ops {
        if vols.is_empty() || (vols.len() < 3 && rng.below(30) == 0) {
            let kind = if made.is_multiple_of(2) {
                VolumeKind::File
            } else {
                VolumeKind::Service
            };
            let v = p
                .create_volume(&format!("v{made}"), [made as u8; 16], kind, ROOT, t)
                .unwrap();
            made += 1;
            vols.push((v, vec![ROOT_OBJ], Vec::new()));
            continue;
        }
        let i = rng.below(vols.len() as u64) as usize;
        let (v, dirs, files) = &mut vols[i];
        let v = *v;
        match rng.below(100) {
            0..=17 if files.len() < 16 => {
                let d = dirs[rng.below(dirs.len() as u64) as usize];
                let name = format!("f{op}").into_bytes();
                let o = p.create(v, d, &name, ObjKind::File, ROOT, t).unwrap();
                files.push((o, d, name));
            }
            18..=22 if dirs.len() < 6 => {
                let d = dirs[rng.below(dirs.len() as u64) as usize];
                let o = p
                    .create(v, d, format!("d{op}").as_bytes(), ObjKind::Dir, ROOT, t)
                    .unwrap();
                dirs.push(o);
            }
            23..=69 if !files.is_empty() => {
                let (o, _, _) = files[rng.below(files.len() as u64) as usize];
                let len = match rng.below(4) {
                    0 => rng.below(2_000),
                    1 => rng.below(3 * PAGE),
                    _ => rng.below(160 * 1024),
                };
                let off = match rng.below(3) {
                    0 => rng.below(4) * PAGE * u64::from(BIG),
                    1 => rng.below(64) * PAGE,
                    _ => rng.below(400 * 1024),
                };
                p.write(v, o, off, &body(op, len), t).unwrap();
            }
            70..=79 if !files.is_empty() => {
                let (o, _, _) = files[rng.below(files.len() as u64) as usize];
                let size = p.stat(v, o).unwrap().size;
                p.set_size(v, o, rng.below(size + 2 * PAGE), t).unwrap();
            }
            80..=89 if !files.is_empty() => {
                let (o, d, name) = files.swap_remove(rng.below(files.len() as u64) as usize);
                p.unlink(v, d, &name, t).unwrap();
                let _ = o;
            }
            90..=91 if vols.len() > 1 => {
                p.remove_volume(v).unwrap();
                vols.swap_remove(i);
                removed += 1;
            }
            _ => {}
        }
        if op % 10 == 9 {
            p.commit(t).unwrap();
            t += 2 * S;
            commits += 1;
            let what = format!("seed {seed}, commit {commits}");
            clean(&mut p, &what);
            if commits.is_multiple_of(10) {
                p = reopen(p, Mode::ReadWrite);
                clean(&mut p, &format!("{what}, reopened"));
            }
            if commits.is_multiple_of(25) {
                let mut disk = p.into_disk();
                let reached = verify_kept_roots(&mut disk);
                p = Pool::open(disk, Mode::ReadWrite).unwrap();
                allocation_matches(&p, &reached, &what);
                clean(&mut p, &format!("{what}, after the tests' walk"));
            }
        }
    }
    assert!(removed >= 2, "seed {seed}: {removed} volumes removed");
}

#[test]
fn fresh_and_busy_pools_are_clean() {
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let r = clean(&mut p, "fresh");
    assert!(r.blocks_verified > 0 && r.repaired.is_empty(), "{r:?}");
    let mut p = reopen(p, Mode::ReadOnly);
    clean(&mut p, "fresh, read-only");
    let mut p = reopen(p, Mode::ReadWrite);
    clean(&mut p, "fresh, reopened");
    // With changes not committed the check does nothing.
    let v = p
        .create_volume("x", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    assert_eq!(p.check(), Err(Error::Invalid));
    p.commit(S).unwrap();
    let o = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.commit(2 * S).unwrap();
    p.write(v, o, 0, b"not yet", 3 * S).unwrap();
    assert_eq!(p.check(), Err(Error::Invalid));
    p.commit(3 * S).unwrap();
    clean(&mut p, "after the write");

    // Task 6's and Task 7's model runs check after every commit and every reopen (shorter runs
    // than their own tests), then the busy run with removed volumes.
    super::dir::model_run(5_000, 3);
    super::data::model_run(400, 3, 2 * MIB);
    busy_run(1_200, 1);
}

/// Files and their paths.
type Files = Vec<(ObjId, Vec<u8>)>;

/// A 32 MiB pool with volume "home": four directories of 40 files each, 600 bytes inline;
/// returns it with the volume and every file (object, path).
fn populated() -> (Pool<SimDisk>, VolId, Files) {
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [3; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let mut files = Vec::new();
    let dirs: Vec<(ObjId, String)> = (0..4)
        .map(|d| {
            let name = format!("d{d}");
            let o = p
                .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, ROOT, S)
                .unwrap();
            (o, name)
        })
        .collect();
    for (d, dname) in &dirs {
        for f in 0..40 {
            let name = format!("file{f}");
            let o = p
                .create(v, *d, name.as_bytes(), ObjKind::File, ROOT, S)
                .unwrap();
            p.write(v, o, 0, &body(o.0, 600), S).unwrap();
            files.push((o, format!("{dname}/{name}").into_bytes()));
            // What the calls reserve comes back at each commit.
            if files.len() % 10 == 0 {
                p.commit(files.len() as u64 * S).unwrap();
            }
        }
    }
    (p, v, files)
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn malformed_inline_inode_never_establishes_healthy_coverage() {
    use crate::{health, object::inode_key, sim::Attempt};
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [11; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let o = p
        .create(v, ROOT_OBJ, b"inline", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, o, 0, b"small", S).unwrap();
    p.commit(S).unwrap();
    assert!(p.inline_bytes(v, o).unwrap().is_some());
    let mut encoded = p.inode(v, o).unwrap().encode();
    encoded[0] = 0xff;
    p.vput(v, inode_key(o), &encoded).unwrap();
    p.commit(2 * S).unwrap();
    let mut p = reopen(p, Mode::ReadOnly);
    assert!(matches!(p.stat(v, o), Err(Error::Damaged(_))));
    let mut d = p.into_disk();
    d.start_attempts();
    let result = health::diagnose(&mut d);
    assert_eq!(result.state(), health::State::ReadOnly);
    assert!(!result.complete());
    assert_eq!(result.denied_mutations(), 0);
    assert!(
        result
            .report()
            .unwrap()
            .damaged
            .iter()
            .any(|e| e.obj == Some(o) && e.what == DamageKind::Decode)
    );
    assert!(
        d.take_attempts()
            .iter()
            .all(|op| matches!(op, Attempt::Read(..)))
    );
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn checking_a_writable_pool_observes_without_writing() {
    use crate::sim::Attempt;
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("service", [1; 16], VolumeKind::Service, ROOT, S)
        .unwrap();
    let o = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, o, 0, &[7; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_reference(v, o, 0).unwrap().unwrap().0;
    let physical = copies(&p, &ptr);
    let at = physical[1];
    let stat = p.stat(v, o).unwrap();
    smash(&mut p, at);
    let disk_image = p.disk_mut().image().to_vec();
    let state = space_state(&p);
    p.take_events();
    for _ in 0..2 {
        p.disk_mut().start_attempts();
        let report = p.check().unwrap();
        let ops = p.disk_mut().take_attempts();
        assert!(
            ops.iter().all(|op| matches!(op, Attempt::Read(..))),
            "{ops:?}"
        );
        for &copy in &physical {
            assert!(ops.contains(&Attempt::Read(copy * PAGE, BLOCK)));
        }
        assert_eq!(p.disk_mut().image(), disk_image);
        assert!(p.take_events().is_empty());
        assert_eq!(space_state(&p), state);
        assert!(!report.is_clean());
        assert!(report.repaired.is_empty());
        assert_eq!(
            report.replica_faults,
            vec![crate::ReplicaFinding {
                commit: p.last_commit(),
                pointer: ptr,
                file: Some(crate::FileRange {
                    volume: [1; 16],
                    object: o,
                    owner: stat.uid,
                    data_generation: stat.data_gen,
                    offset: 0,
                    length: BLOCK as u64,
                    snapshot: None,
                }),
                fault: crate::ReplicaFault {
                    replica: 1,
                    physical: at,
                    what: DamageKind::Checksum,
                },
            }]
        );
        assert!(!report.faults_truncated);
    }
}

#[test]
fn stepped_diagnosis_limits_reads_and_resumes_without_replay() {
    use crate::{DiskError, sim::Attempt};
    use core::cell::Cell;
    struct Observed<'a> {
        disk: &'a mut SimDisk,
        reads: &'a Cell<(usize, usize)>,
    }
    impl Disk for Observed<'_> {
        fn size(&self) -> u64 {
            self.disk.size()
        }
        fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
            let (n, bytes) = self.reads.get();
            self.reads.set((n + 1, bytes + buf.len()));
            self.disk.read(off, buf)
        }
        fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
            panic!("diagnosis attempted to write");
        }
        fn flush(&mut self) -> Result<(), DiskError> {
            panic!("diagnosis attempted to flush");
        }
    }
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("service", [1; 16], VolumeKind::Service, ROOT, S)
        .unwrap();
    let o = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    let data = vec![3; BIG as usize * BLOCK];
    p.write(v, o, 0, &data, S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_reference(v, o, 0).unwrap().unwrap().0;
    let physical = copies(&p, &ptr);
    p.write(v, o, 0, &[9; BLOCK], 2 * S).unwrap();
    if crate::format::STAGE6 {
        let mut dirty = p.check_steps().unwrap();
        assert_eq!(dirty.step(1), Err(Error::Invalid));
    } else {
        assert!(matches!(p.check_steps(), Err(Error::ReadOnly)));
    }
    p.commit(2 * S).unwrap();
    if crate::format::STAGE6 {
        assert_eq!(physical.len(), 2);
        smash(&mut p, physical[1]);
        p.store.disk_mut().start_attempts();
        {
            let mut walk = p.check_steps().unwrap();
            let report = (0..5000).find_map(|_| walk.step(1).unwrap()).unwrap();
            assert_eq!(report.replica_faults[0].pointer, ptr);
        }
        assert!(
            p.store
                .disk_mut()
                .take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
    }
    let mut disk = p.into_disk();
    let expected = Pool::open(&mut disk, Mode::ReadOnly)
        .unwrap()
        .check()
        .unwrap();
    if crate::format::STAGE6 {
        assert_eq!(expected.replica_faults[0].pointer, ptr);
    }
    let reads = Cell::new((0usize, 0usize));
    for budget in [1, 7, 64] {
        disk.start_attempts();
        let mut view = Pool::open(
            Observed {
                disk: &mut disk,
                reads: &reads,
            },
            Mode::ReadOnly,
        )
        .unwrap();
        let mut walk = view.check_steps().unwrap();
        let mut turns = 0;
        loop {
            turns += 1;
            assert!(turns < 5000, "walk did not make progress");
            reads.set((0, 0));
            let result = walk.step(budget).unwrap();
            let (ops, bytes) = reads.get();
            let depth = if crate::format::STAGE6 {
                1
            } else {
                crate::format::MAX_HEIGHT
            };
            assert!(ops <= budget * 2 * depth, "{ops}");
            assert!(bytes <= budget * 2 * BIG as usize * BLOCK, "{bytes}");
            if let Some(report) = result {
                assert_eq!(report, expected);
                break;
            }
        }
        assert!(turns > 1);
        assert_eq!(walk.step(1), Err(Error::Invalid));
        drop(walk);
        drop(view);
        let ops = disk.take_attempts();
        assert!(ops.iter().all(|op| matches!(op, Attempt::Read(..))));
        if crate::format::STAGE6 {
            for at in &physical {
                assert_eq!(
                    ops.iter()
                        .filter(|op| **op == Attempt::Read(*at * PAGE, data.len()))
                        .count(),
                    1
                );
            }
        }
    }
    let mut p = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    {
        let mut cancelled = p.check_steps().unwrap();
        assert_eq!(cancelled.step(1), Ok(None));
    }
    assert_eq!(p.check().unwrap(), expected);
}

#[test]
fn metadata_damage_is_repaired() {
    let (mut p, v, files) = populated();
    let mut nodes: BTreeMap<u64, BlockPtr> = BTreeMap::new();
    for b in p.reachable().unwrap() {
        if b.kind == KIND_NODE {
            nodes.insert(b.addr, b);
        }
    }
    assert!(nodes.len() >= 30, "{} nodes", nodes.len());
    let mut rng = Rng::new(9);
    let mut want = BTreeSet::new();
    while want.len() < 20 {
        let all: Vec<&BlockPtr> = nodes.values().collect();
        let b = *all[rng.below(all.len() as u64) as usize];
        if !want.insert(b.addr) {
            continue;
        }
        let at = copies(&p, &b);
        assert_eq!(at.len(), 2);
        smash(&mut p, at[rng.below(2) as usize]);
    }
    let want: Vec<u64> = want.into_iter().collect();
    let image = p.disk_mut().image().to_vec();

    // Read-only: listed, not rewritten, and the pool is clean (a good copy of each is left).
    let mut q = Pool::open(SimDisk::from_image(image), Mode::ReadOnly).unwrap();
    let w0 = q.disk_mut().writes();
    if crate::format::STAGE6 {
        let expected = |report: &CheckReport| {
            assert!(!report.is_clean());
            assert!(report.repaired.is_empty() && report.damaged.is_empty());
            assert_eq!(
                report
                    .replica_faults
                    .iter()
                    .map(|f| f.pointer.addr)
                    .collect::<Vec<_>>(),
                want
            );
        };
        expected(&q.check().unwrap());
        assert_eq!(q.disk_mut().writes(), w0);
        let before = p.disk_mut().writes();
        p.take_events();
        let first = p.check().unwrap();
        expected(&first);
        assert_eq!(p.check().unwrap(), first);
        assert_eq!(p.disk_mut().writes(), before);
        assert!(p.take_events().is_empty());
        let mut p = reopen(p, Mode::ReadWrite);
        expected(&p.check().unwrap());
        for (o, _) in &files {
            assert_eq!(contents(&mut p, v, *o).unwrap(), body(o.0, 600));
        }
        return;
    }
    let r = clean(&mut q, "read-only");
    assert_eq!(r.repaired, want);
    assert_eq!(q.disk_mut().writes(), w0, "a read-only check writes");

    // Read-write: rewritten from the good copy, each listed once and logged.
    p.take_events();
    let r = clean(&mut p, "read-write");
    assert_eq!(r.repaired, want);
    let logged: BTreeSet<u64> = p
        .take_events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Repaired { addr } => Some(addr),
            _ => None,
        })
        .collect();
    assert_eq!(logged.into_iter().collect::<Vec<_>>(), want);
    let again = clean(&mut p, "a second check");
    assert!(again.repaired.is_empty(), "{}", summary(&again));
    assert_eq!(again.blocks_verified, r.blocks_verified);
    // Every copy reads right now, after a reopen too.
    let mut p = reopen(p, Mode::ReadWrite);
    let r = clean(&mut p, "reopened");
    assert!(r.repaired.is_empty(), "{}", summary(&r));
    for (o, _) in &files {
        assert_eq!(contents(&mut p, v, *o).unwrap(), body(o.0, 600));
    }
}

#[test]
fn data_damage_names_the_file() {
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [4; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let mk = |p: &mut Pool<SimDisk>, d: ObjId, name: &str, kind: ObjKind| {
        p.create(v, d, name.as_bytes(), kind, ROOT, S).unwrap()
    };
    let a = mk(&mut p, ROOT_OBJ, "a", ObjKind::Dir);
    let b = mk(&mut p, a, "b.txt", ObjKind::File);
    let c = mk(&mut p, a, "c.txt", ObjKind::File);
    let d = mk(&mut p, ROOT_OBJ, "d", ObjKind::Dir);
    let e = mk(&mut p, d, "e.bin", ObjKind::File);
    let f = mk(&mut p, ROOT_OBJ, "f.txt", ObjKind::File);
    let want: Vec<(ObjId, Vec<u8>)> = vec![
        (b, body(1, 3 * PAGE)),
        (c, body(2, 500)),
        (e, body(3, PAGE * u64::from(BIG))),
        (f, body(4, 2 * PAGE + 9)),
    ];
    for (o, bytes) in &want {
        p.write(v, *o, 0, bytes, S).unwrap();
    }
    p.commit(2 * S).unwrap();
    let extents = p.file_extents(v, b).unwrap();
    assert_eq!(extents.len(), 3, "{extents:?}");
    let (off, bad) = extents[1];
    assert_eq!((off, bad.kind, bad.blocks), (PAGE, KIND_DATA, 1));
    let at = copies(&p, &bad);
    assert_eq!(at.len(), 1);
    smash(&mut p, at[0]);

    let named = vec![DamagedItem {
        volume: String::from("home"),
        path: Some(b"a/b.txt".to_vec()),
        obj: Some(b),
        what: DamageKind::Checksum,
    }];
    for round in 0..2 {
        let r = p.check().unwrap();
        assert_eq!(r.damaged, named, "round {round}: {}", summary(&r));
        assert!(!r.is_clean());
        assert!(r.repaired.is_empty() && r.leaked == 0 && r.doubly_used == 0);
        assert_eq!(r.free_recorded, r.free_recomputed);
        for (o, bytes) in &want[1..] {
            assert_eq!(&contents(&mut p, v, *o).unwrap(), bytes, "{o:?}");
        }
        let mut buf = vec![0u8; PAGE as usize];
        for (page, ok) in [(0, true), (1, false), (2, true)] {
            let got = p.read(v, b, page * PAGE, &mut buf);
            if ok {
                assert_eq!(got, Ok(PAGE as usize));
                let lo = (page * PAGE) as usize;
                assert_eq!(&buf[..], &want[0].1[lo..lo + PAGE as usize]);
            } else {
                assert!(
                    matches!(got, Err(Error::Damaged(d)) if d.obj == Some(b)),
                    "{got:?}"
                );
            }
        }
        p = reopen(p, Mode::ReadWrite);
    }
}

/// The interior node of level 1 among `ptrs` (a volume tree's nodes) with the most children,
/// and its children.
fn bottom_interior(p: &mut Pool<SimDisk>, tree: u64, ptrs: &[BlockPtr]) -> Vec<(Key, BlockPtr)> {
    let mut best: Vec<(Key, BlockPtr)> = Vec::new();
    for b in ptrs.iter().filter(|b| b.level == 1) {
        let bytes = p.store.read(b).unwrap();
        let Node::Interior { items, .. } =
            Node::decode(bytes[..].try_into().unwrap(), tree).unwrap()
        else {
            panic!("level 1 is interior");
        };
        if items.len() > best.len() {
            best = items;
        }
    }
    best
}

/// A pending list that names a block a kept root still reaches (K2): the block would be freed
/// and reused under a live tree. The check counts it in `doubly_used` and does not call it
/// damage.
#[test]
fn a_pending_block_still_reached_is_doubly_used() {
    use crate::format::TY_PENDING;
    use crate::space::encode_pending;
    let (mut p, v, _) = populated();
    clean(&mut p, "before");
    let leaf = p
        .vol_blocks(v)
        .unwrap()
        .into_iter()
        .find(|b| b.level == 0)
        .unwrap();
    let last = p.last_commit();
    let key = Key {
        obj: last + 1,
        ty: TY_PENDING,
        off: 1000,
    };
    let list = encode_pending(&[(leaf.addr, 1, 0)]);
    p.pool_tree
        .insert(&mut p.cache, &mut p.store, key, &list)
        .unwrap();
    p.commit(1000 * S).unwrap();
    let r = p.check().unwrap();
    assert!(
        r.doubly_used == 1 && r.damaged.is_empty(),
        "{}",
        summary(&r)
    );
}

#[test]
fn both_copies_bad_names_what_is_below() {
    let (mut p, v, files) = populated();
    let tree = 256 + v.0;
    let ptrs = p.vol_blocks(v).unwrap();
    let kids = bottom_interior(&mut p, tree, &ptrs);
    assert!(kids.len() >= 6, "{} leaves under one node", kids.len());
    // A leaf of the files' own items (objects 6 and up; the directories' entries are below),
    // with both its bounds from the separators, the upper one an inode's key if one is (the
    // object it starts has no key in the leaf).
    let i = (1..kids.len() - 1)
        .find(|&i| kids[i].0.obj > 6 && kids[i + 1].0.ty == TY_INODE)
        .unwrap_or(kids.len() / 2);
    let (lo, leaf) = kids[i];
    let hi = kids[i + 1].0;
    assert!(lo.obj > 6, "{lo:?}");
    for at in copies(&p, &leaf) {
        smash(&mut p, at);
    }
    // What a readable entry leads to and whose keys may lie in [lo, hi).
    let meets = |o: u64| {
        let first = Key {
            obj: o,
            ty: TY_INODE,
            off: 0,
        };
        let past = Key {
            obj: o + 1,
            ty: 0,
            off: 0,
        };
        first < hi && past > lo
    };
    let expect: BTreeMap<u64, Vec<u8>> = files
        .iter()
        .filter(|(o, _)| meets(o.0))
        .map(|(o, path)| (o.0, path.clone()))
        .collect();
    assert!(!expect.is_empty());

    let r = p.check().unwrap();
    assert!(!r.is_clean());
    assert!(r.leaked == 0 && r.doubly_used == 0, "{}", summary(&r));
    let mut got = BTreeMap::new();
    for item in &r.damaged {
        assert_eq!(item.volume, "home", "{item:?}");
        assert_eq!(item.what, DamageKind::Checksum, "{item:?}");
        let o = item.obj.unwrap_or_else(|| panic!("unnamed: {item:?}"));
        assert!(
            got.insert(o.0, item.path.clone().unwrap()).is_none(),
            "twice: {item:?}"
        );
    }
    assert_eq!(got, expect);
    // The rest of the volume reads (reopened: the clean node cache still holds the leaf).
    let mut p = if crate::format::STAGE6 {
        super::pool::assert_ownership_refused(p.disk_mut());
        reopen(p, Mode::ReadOnly)
    } else {
        reopen(p, Mode::ReadWrite)
    };
    for (o, path) in &files {
        let r = contents(&mut p, v, *o);
        if expect.contains_key(&o.0) {
            assert!(matches!(r, Err(Error::Damaged(_))), "{path:?}: {r:?}");
        } else {
            assert_eq!(
                r.unwrap(),
                body(o.0, 600),
                "{:?}",
                String::from_utf8_lossy(path)
            );
        }
    }
}

/// The bitmap pages of every chunk: what a commit after a rebuild writes.
fn bitmap_pages(p: &Pool<SimDisk>) -> u64 {
    let map = p.store.chunks();
    pages(map.chunk_blocks()) * map.iter().count() as u64
}

/// One item of damage with neither a path nor an object.
fn unnamed(volume: &str) -> Vec<DamagedItem> {
    vec![DamagedItem {
        volume: String::from(volume),
        path: None,
        obj: None,
        what: DamageKind::Checksum,
    }]
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn retained_only_data_and_bitmap_replicas_are_observed() {
    use crate::sim::Attempt;
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("service", [1; 16], VolumeKind::Service, ROOT, S)
        .unwrap();
    let o = p
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, o, 0, &[7; BLOCK], S).unwrap();
    let old = p.commit(S).unwrap();
    let data = p.file_reference(v, o, 0).unwrap().unwrap().0;
    let old_generation = p.stat(v, o).unwrap().data_gen;
    let bitmap = data_bitmap_page(&mut p, v, o);
    p.write(v, o, 0, &[9; BLOCK], 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    assert_ne!(p.file_reference(v, o, 0).unwrap().unwrap().0, data);
    assert_ne!(data_bitmap_page(&mut p, v, o), bitmap);
    let mut physical = Vec::new();
    for ptr in [data, bitmap] {
        let stripes = copies(&p, &ptr);
        assert_eq!(stripes.len(), 2);
        physical.extend_from_slice(&stripes);
        smash(&mut p, stripes[1]);
    }
    assert_ne!(p.stat(v, o).unwrap().data_gen, old_generation);
    let mut disk = p.into_disk();
    disk.start_attempts();
    let mut q = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    let report = q.check().unwrap();
    let mut out = [0; BLOCK];
    assert_eq!(q.read(v, o, 0, &mut out).unwrap(), BLOCK);
    assert_eq!(out, [9; BLOCK]);
    drop(q);
    let ops = disk.take_attempts();
    assert!(ops.iter().all(|op| matches!(op, Attempt::Read(..))));
    for at in physical {
        assert!(
            ops.contains(&Attempt::Read(at * PAGE, BLOCK)),
            "omitted replica {at}"
        );
    }
    assert!(!report.is_clean() && report.repaired.is_empty());
    assert_eq!(report.replica_faults.len(), 2);
    let older = report
        .replica_faults
        .iter()
        .find(|f| f.pointer == data)
        .unwrap();
    assert_eq!(older.file.unwrap().data_generation, old_generation);
    assert!(
        report
            .replica_faults
            .iter()
            .find(|f| f.pointer == bitmap)
            .unwrap()
            .file
            .is_none()
    );
    for ptr in [data, bitmap] {
        assert!(
            report
                .replica_faults
                .iter()
                .any(|f| f.commit == old && f.pointer == ptr && f.fault.replica == 1)
        );
    }
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn identical_tree_shortcut_cannot_admit_a_future_birth() {
    use crate::{
        OpenError,
        format::Slot,
        ring::{COPIES, RING_SLOTS, recent_pos, slot_block},
        sim::Attempt,
    };
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    p.commit(S).unwrap();
    p.test_put(tkey(1), b"newer").unwrap();
    p.commit(2 * S).unwrap();
    let n = p.label.pool_blocks;
    let mut disk = p.into_disk();
    let mut bytes = [0; BLOCK];
    disk.read(slot_block(n, 0, recent_pos(2)) * PAGE, &mut bytes)
        .unwrap();
    let mut newer = Slot::decode(&bytes).unwrap();
    assert_eq!(newer.pool_root.birth, 2);
    newer.commit = 1;
    newer.time_ns = S;
    let mut changed = 0;
    for copy in 0..COPIES {
        for pos in 0..RING_SLOTS {
            let at = slot_block(n, copy, pos) * PAGE;
            disk.read(at, &mut bytes).unwrap();
            if Slot::decode(&bytes).is_ok_and(|s| s.commit == 1) {
                disk.write(at, &newer.encode().unwrap()).unwrap();
                changed += 1;
            }
        }
    }
    assert!(changed >= 2);
    disk.flush().unwrap();
    disk.start_attempts();
    let mut view = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    let report = view.check().unwrap();
    assert!(!report.is_clean() && !report.damaged.is_empty());
    drop(view);
    assert!(matches!(
        Pool::open(&mut disk, Mode::ReadWrite),
        Err(OpenError::Damaged(_))
    ));
    assert!(
        disk.take_attempts()
            .iter()
            .all(|op| matches!(op, Attempt::Read(..)))
    );
}

#[cfg(feature = "stage6-fixtures")]
#[test]
fn older_slot_cannot_borrow_the_current_bootstrap() {
    use crate::{
        OpenError,
        format::Slot,
        ring::{COPIES, RING_SLOTS, slot_block},
        sim::Attempt,
    };
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    // Two idle commits share a tree but must each authenticate its bootstrap.
    p.commit(S).unwrap();
    p.commit(2 * S).unwrap();
    let n = p.label.pool_blocks;
    let image = p.into_disk().image().to_vec();
    for change_all in [false, true] {
        let mut disk = SimDisk::from_image(image.clone());
        let mut changed = 0;
        for copy in 0..COPIES {
            if !change_all && copy != 1 {
                continue;
            }
            for pos in 0..RING_SLOTS {
                let off = slot_block(n, copy, pos) * PAGE;
                let mut bytes = [0; BLOCK];
                disk.read(off, &mut bytes).unwrap();
                if let Ok(mut slot) = Slot::decode(&bytes)
                    && slot.commit == 1
                {
                    slot.bootstrap[0].stripes[1] += 1;
                    disk.write(off, &slot.encode().unwrap()).unwrap();
                    changed += 1;
                }
            }
        }
        assert!(changed > 0);
        disk.flush().unwrap();
        disk.start_attempts();
        if change_all {
            let mut view = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
            let report = view.check().unwrap();
            assert!(!report.is_clean() && !report.damaged.is_empty());
        } else {
            assert!(matches!(
                Pool::open(&mut disk, Mode::ReadOnly),
                Err(OpenError::Damaged(_))
            ));
        }
        assert!(matches!(
            Pool::open(&mut disk, Mode::ReadWrite),
            Err(OpenError::Damaged(_))
        ));
        assert!(
            disk.take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
    }
}

#[test]
fn damage_only_older_roots_reach_is_named_by_volume() {
    let (mut p, v, files) = populated();
    let nodes = |p: &mut Pool<SimDisk>, v: VolId| -> BTreeMap<u64, BlockPtr> {
        p.vol_blocks(v)
            .unwrap()
            .into_iter()
            .map(|b| (b.addr, b))
            .collect()
    };
    // A leaf of a live volume's tree that only the older roots reach (replaced since).
    let before = nodes(&mut p, v);
    let (o, _) = files[100];
    p.write(v, o, 0, &body(1, 600), 100 * S).unwrap();
    p.commit(100 * S).unwrap();
    let after = nodes(&mut p, v);
    let old_leaf = before
        .values()
        .find(|b| b.level == 0 && !after.contains_key(&b.addr))
        .copied()
        .unwrap();
    for at in copies(&p, &old_leaf) {
        smash(&mut p, at);
    }
    let r = p.check().unwrap();
    assert_eq!(r.damaged, unnamed("home"), "{}", summary(&r));
    assert!(r.leaked == 0 && r.doubly_used == 0, "{}", summary(&r));

    // A removed volume's node that only an older root's cursor reaches: its walk released it.
    let (mut p, _, _) = populated();
    let gone = p
        .create_volume("gone", [8; 16], VolumeKind::File, ROOT, 200 * S)
        .unwrap();
    for f in 0..60u64 {
        let o = p
            .create(
                gone,
                ROOT_OBJ,
                format!("g{f}").as_bytes(),
                ObjKind::File,
                ROOT,
                200 * S,
            )
            .unwrap();
        p.write(gone, o, 0, &body(f, 600), 200 * S).unwrap();
        if f % 10 == 9 {
            p.commit((200 + f) * S).unwrap();
        }
    }
    p.set_free_budget(3);
    p.remove_volume(gone).unwrap();
    let mut t = 300 * S;
    for _ in 0..5 {
        p.commit(t).unwrap();
        t += 10 * S;
    }
    let newest: BTreeSet<u64> = p
        .dead_blocks(gone)
        .unwrap()
        .iter()
        .map(|b| b.addr)
        .collect();
    let older = p.last_commit() - 2;
    let image = p.disk_mut().image().to_vec();
    let mut disk = SimDisk::from_image(image);
    let released = Pool::open_at(&mut disk, older, Mode::ReadOnly)
        .unwrap()
        .dead_blocks(gone)
        .unwrap()
        .into_iter()
        .find(|b| !newest.contains(&b.addr))
        .unwrap();
    for at in copies(&p, &released) {
        smash(&mut p, at);
    }
    let r = p.check().unwrap();
    assert_eq!(
        r.damaged,
        unnamed(&format!("#{}", gone.0)),
        "{}",
        summary(&r)
    );
    assert!(r.leaked == 0 && r.doubly_used == 0, "{}", summary(&r));
}

#[test]
fn a_bitmap_lie_is_found() {
    let mut t = S;
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [5; 16], VolumeKind::File, ROOT, t)
        .unwrap();
    let o = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, t).unwrap();
    p.write(v, o, 0, &body(1, 2 * PAGE), t).unwrap();
    p.commit(t).unwrap();
    t += 10 * S;
    clean(&mut p, "before");
    // A free block of a DATA chunk: allocated in the lie.
    let data = p.file_extents(v, o).unwrap()[0].1;
    let cb = p.store.chunks().chunk_blocks();
    let chunk = data.addr / cb;
    let bits = p.store.space().bitmap(chunk).unwrap().to_vec();
    let free = (0..cb)
        .find(|b| bits[(b / 8) as usize] & (1 << (b % 8)) == 0)
        .unwrap()
        + chunk * cb;

    // (lie, leaked, doubly used): a block in use shown free, then a free block shown used.
    for (addr, leaked, doubly) in [(data.addr, 0, 1), (free, 1, 0)] {
        p.flip_bit(addr).unwrap();
        // A commit that writes a tree writes the lie (a commit with nothing else to write
        // writes only its slot, R32).
        p.test_put(tkey(addr), b"lie").unwrap();
        p.commit(t).unwrap();
        t += 10 * S;
        // Keep the original session for the explicit rebuild below.
        // Only a legacy pool can admit a writer on a leaked bit.
        if doubly != 0 || crate::format::STAGE6 {
            let disk = p.disk_mut();
            let writes = disk.writes();
            assert!(matches!(
                Pool::open(&mut *disk, Mode::ReadWrite),
                Err(crate::OpenError::Damaged(_))
            ));
            assert_eq!(disk.writes(), writes);
        } else {
            p = reopen(p, Mode::ReadWrite);
        }
        for (round, r) in [
            p.check().unwrap(),
            reopen_ro_then(&mut p, |q| q.check().unwrap()),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                (r.leaked, r.doubly_used),
                (leaked, doubly),
                "block {addr}, round {round}: {}",
                summary(&r)
            );
            assert!(r.damaged.is_empty() && !r.is_clean());
            assert_eq!(r.free_recorded + leaked, r.free_recomputed + doubly);
        }
        assert_eq!(
            reopen_ro_then(&mut p, |q| q.rebuild_space()),
            Err(Error::ReadOnly)
        );
        p.rebuild_space().unwrap();
        assert_eq!(
            p.store.space().reserved().meta,
            COMMIT_RESERVE + bitmap_pages(&p) + p.freed_pages()
        );
        clean(&mut p, "rebuilt, before the commit");
        p.commit(t).unwrap();
        t += 10 * S;
        assert_eq!(
            p.overruns(),
            0,
            "the rebuilt bitmaps' commit drew more than reserved"
        );
        clean(&mut p, "rebuilt");
        p = reopen(p, Mode::ReadWrite);
        clean(&mut p, "rebuilt, reopened");
    }
    assert_eq!(contents(&mut p, v, o).unwrap(), body(1, 2 * PAGE));
    // Not with changes uncommitted.
    p.write(v, o, 0, b"x", t).unwrap();
    assert_eq!(p.rebuild_space(), Err(Error::Invalid));
}

/// Runs `f` on the pool's disk opened read-only, then gives the disk back to `p`.
fn reopen_ro_then<T>(p: &mut Pool<SimDisk>, f: impl FnOnce(&mut Pool<SimDisk>) -> T) -> T {
    let image = p.disk_mut().image().to_vec();
    let mut q = Pool::open(SimDisk::from_image(image), Mode::ReadOnly).unwrap();
    f(&mut q)
}

/// A replacement bitmap restores current accounting. A retained slot may
/// still name the damaged page until the last such slot ages out.
pub(super) fn check_rebuilt(p: &mut Pool<SimDisk>, page: BlockPtr, last: u64, what: &str) {
    if !crate::format::STAGE6
        || !p
            .kept_roots()
            .iter()
            .any(|h| (page.birth..=last).contains(&h.commit))
    {
        clean(p, what);
        return;
    }
    let report = p.check().unwrap();
    assert_eq!(report.replica_faults.len(), 2, "{what}");
    for (i, f) in report.replica_faults.iter().enumerate() {
        assert_eq!(f.pointer, page);
        assert_eq!(f.fault.replica as usize, i);
        assert!((page.birth..=last).contains(&f.commit));
    }
    assert!(report.damaged.is_empty() && report.repaired.is_empty());
    assert_eq!(
        report.doubly_used + report.leaked + report.next_obj_behind,
        0
    );
    assert_eq!(report.free_recorded, report.free_recomputed);
    assert!(!report.is_clean() && !report.faults_truncated);
}

#[test]
fn unreadable_bitmaps_are_rebuilt() {
    let mut t = S;
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [6; 16], VolumeKind::File, ROOT, t)
        .unwrap();
    let mut files = Vec::new();
    for i in 0..12u64 {
        let o = p
            .create(
                v,
                ROOT_OBJ,
                format!("f{i}").as_bytes(),
                ObjKind::File,
                ROOT,
                t,
            )
            .unwrap();
        files.push(o);
    }
    // Commits that rewrite and cut files: older kept roots and pending lists.
    for c in 0..8u64 {
        for (i, &o) in files.iter().enumerate() {
            let len = (i as u64 + c) % 5 * PAGE + 77;
            p.set_size(v, o, 0, t).unwrap();
            p.write(v, o, 0, &body(c * 100 + i as u64, len), t).unwrap();
        }
        p.commit(t).unwrap();
        t += 10 * S;
    }
    clean(&mut p, "after the rewrites");
    // Then the old data is released: the DATA chunks hold only what the files have.
    for _ in 0..70 {
        p.commit(t).unwrap();
        t += 10 * S;
    }
    clean(&mut p, "before");
    // A DATA chunk's bitmap page (its `TY_SPACE` item in the pool tree), both copies.
    let data = files
        .iter()
        .find_map(|&o| p.file_extents(v, o).unwrap().first().copied())
        .unwrap()
        .1;
    let chunk = data.addr / p.store.chunks().chunk_blocks();
    let item = p
        .pool_tree
        .get(&mut p.cache, &mut p.store, &space_key(chunk, 0))
        .unwrap()
        .unwrap();
    let page = decode_ptr(&item).unwrap();
    assert_eq!(page.kind, KIND_BITMAP);
    let whole = p.disk_mut().image().to_vec();
    for at in copies(&p, &page) {
        smash(&mut p, at);
    }
    let image = p.into_disk().image().to_vec();

    // Both copies a disk error (R9) instead: the same rebuild.
    let mut disk = SimDisk::from_image(whole);
    let at = {
        let q = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadOnly).unwrap();
        copies(&q, &page)
    };
    for &a in &at {
        disk.fail_reads(a * PAGE, PAGE);
    }
    let mut q = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert!(q.take_events().contains(&Event::SpaceRebuilt));
    let last = q.last_commit();
    check_rebuilt(&mut q, page, last, "rebuilt at open, the page a disk error");

    let mut p = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
    assert!(p.take_events().contains(&Event::SpaceRebuilt));
    // Only the chunk whose page did not read is rebuilt, and its pages rewritten (R25); the
    // pages of the chunks the open's release changed are reserved too (R32).
    assert_eq!(
        p.store.space().reserved().meta,
        COMMIT_RESERVE + pages(p.store.chunks().chunk_blocks()) + p.freed_pages()
    );
    check_rebuilt(&mut p, page, last, "rebuilt at open");
    p.commit(t).unwrap();
    t += 10 * S;
    assert_eq!(
        p.overruns(),
        0,
        "the rebuilt bitmaps' commit drew more than reserved"
    );
    // Current accounting is sound. Older roots still reach the bad page.
    check_rebuilt(&mut p, page, last, "one commit on");
    let mut p = reopen(p, Mode::ReadWrite);
    assert!(!p.take_events().contains(&Event::SpaceRebuilt));
    check_rebuilt(&mut p, page, last, "one commit on, reopened");
    for c in 0..70 {
        p.commit(t).unwrap();
        t += 10 * S;
        if c < 5 || c % 10 == 9 {
            check_rebuilt(&mut p, page, last, &format!("{} commits on", c + 2));
        }
    }

    // Read-only: it opens, with nothing marked allocated in that chunk, and every file reads;
    // the check leaves that chunk out and names no damage (R20).
    let mut q = Pool::open(SimDisk::from_image(image), Mode::ReadOnly).unwrap();
    assert!(!q.take_events().contains(&Event::SpaceRebuilt));
    if crate::format::STAGE6 {
        let report = q.check().unwrap();
        assert!(report.damaged.is_empty() && report.repaired.is_empty());
        assert_eq!(report.replica_faults.len(), 2);
        assert!(report.replica_faults.iter().all(|f| f.pointer == page));
        assert_eq!(
            report.leaked + report.doubly_used + report.next_obj_behind,
            0
        );
        assert_eq!(report.free_recorded, report.free_recomputed);
    } else {
        clean(&mut q, "read-only, the page unreadable");
    }
    for &o in &files {
        contents(&mut q, v, o).unwrap();
    }
}

/// R24: on a pool whose metadata room is nearly gone (pending blocks hold it), the reservations
/// for rewritten bitmaps that do not fit (`rebuild_space`'s, the check's for a bad page, open's)
/// raise no pressure: the next commit keeps every kept root.
#[test]
fn a_refused_rebuild_never_shortens_the_keep() {
    use super::space::{WINDOW, commit, fill, pool};
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    // Full of data; a quarter of the files go; then empty files, a commit each, until a call
    // that needs metadata no longer fits (refused_write_shortens_the_keep's pool).
    let files = fill(&mut p, v, "f", WINDOW, 8, &mut t);
    for (i, (n, _, _)) in files.iter().step_by(4).enumerate() {
        p.unlink(v, ROOT_OBJ, n, t).unwrap();
        if i % 4 == 3 {
            commit(&mut p, &mut t);
        }
    }
    commit(&mut p, &mut t);
    for _ in 0..70 {
        commit(&mut p, &mut t);
    }
    let call = Need::call(0, 0);
    let mut made = 0u64;
    loop {
        let (room, margin) = p.store.space().room();
        if room.unwrap().meta < call.meta + margin + p.store.space().system_blocks().div_ceil(2) {
            break;
        }
        made += 1;
        assert!(made < 2_000, "the metadata room stays");
        let n = format!("e{made:05}").into_bytes();
        p.create(v, ROOT_OBJ, &n, ObjKind::File, ROOT, t).unwrap();
        let events = commit(&mut p, &mut t);
        assert!(!events.contains(&Event::KeepShortened { floor: 4 }));
    }
    // Rebuilds on demand, a commit each (every bitmap rewritten, the old pages pending), until
    // one does not fit.
    let mut rebuilds = 0u64;
    loop {
        match p.rebuild_space() {
            Ok(()) => {
                rebuilds += 1;
                assert!(rebuilds < 500, "the rebuilds always fit");
                let events = commit(&mut p, &mut t);
                assert!(!events.contains(&Event::KeepShortened { floor: 4 }));
            }
            Err(Error::NoSpace) => break,
            Err(e) => panic!("rebuild {rebuilds}: {e:?}"),
        }
    }
    assert!(p.store.space().pending_by_kind().meta > 0);
    let kept = p.kept_roots().len();
    assert_eq!(
        p.store.space().pressure(),
        Kinds::default(),
        "rebuild_space"
    );
    assert_eq!(
        p.store.space().reserved().meta,
        COMMIT_RESERVE + p.freed_pages(),
        "nothing changed"
    );
    let events = commit(&mut p, &mut t);
    assert!(
        !events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    assert_eq!(p.kept_roots().len(), kept);

    // The check's reservation for a bad page that does not fit: no damage, no pressure.
    // The second file stays (every fourth from the first went) and has data.
    let page = data_bitmap_page(&mut p, v, files[1].1);
    for at in copies(&p, &page) {
        smash(&mut p, at);
    }
    let r = p.check().unwrap();
    assert!(r.damaged.is_empty(), "{}", summary(&r));
    assert_eq!(p.store.space().pressure(), Kinds::default(), "the check");
    let events = commit(&mut p, &mut t);
    assert!(
        !events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );

    // The single-page repair can fit even when the full rebuild cannot.
    // Damage any replacement page. Reapplying the XOR to an unchanged
    // page would undo the fault that a read-only check left in place.
    let current = data_bitmap_page(&mut p, v, files[1].1);
    for at in copies(&p, &current) {
        if current != page {
            smash(&mut p, at);
        }
        let mut bytes = [0; BLOCK];
        p.disk_mut().read(at * PAGE, &mut bytes).unwrap();
        assert_ne!(blake3::hash(&bytes).as_bytes(), &current.checksum);
    }
    let mut p = reopen(p, Mode::ReadWrite);
    assert!(p.take_events().contains(&Event::SpaceRebuilt));
    assert_eq!(p.store.space().pressure(), Kinds::default(), "open");
}

/// R32 (item 65): open's rebuild reserves its bitmap writes after the open's release, which may
/// be what makes room for them.
#[test]
fn open_rebuild_reserves_after_the_release() {
    use super::pool::{Model, rewrite_all};
    use super::space::{WINDOW, commit, fill, pool};
    let mut t = S;
    let (mut p, v) = pool(&mut t);
    // a_refused_rebuild_never_shortens_the_keep's pool: full of data, a quarter of the files
    // gone, then empty files, a commit each, until a call that needs metadata no longer fits.
    let files = fill(&mut p, v, "f", WINDOW, 8, &mut t);
    for (i, (n, _, _)) in files.iter().step_by(4).enumerate() {
        p.unlink(v, ROOT_OBJ, n, t).unwrap();
        if i % 4 == 3 {
            commit(&mut p, &mut t);
        }
    }
    commit(&mut p, &mut t);
    for _ in 0..70 {
        commit(&mut p, &mut t);
    }
    let call = Need::call(0, 0);
    let mut made = 0u64;
    loop {
        let (room, margin) = p.store.space().room();
        if room.unwrap().meta < call.meta + margin + p.store.space().system_blocks().div_ceil(2) {
            break;
        }
        made += 1;
        assert!(made < 2_000, "the metadata room stays");
        let n = format!("e{made:05}").into_bytes();
        p.create(v, ROOT_OBJ, &n, ObjKind::File, ROOT, t).unwrap();
        commit(&mut p, &mut t);
    }
    // Then commits that rewrite 40 test items each, whose replaced blocks stay pending, until
    // the metadata room beside the commit's reserve is less than one chunk's bitmap pages.
    let per = pages(p.store.chunks().chunk_blocks());
    let mut model = Model::new();
    let mut round = 0u64;
    loop {
        let (room, _) = p.store.space().room();
        if room.is_none_or(|r| r.meta + p.freed_pages() < per) {
            break;
        }
        round += 1;
        assert!(round < 500, "the metadata room stays");
        rewrite_all(&mut p, &mut model, round, 40);
        commit(&mut p, &mut t);
    }
    assert!(p.store.space().pending_by_kind().meta > 0);
    // A keep shortened under pressure: the disk keeps four roots, and the pending lists the
    // shortening lets go of are still in the newest root, for the open's release.
    p.press();
    let events = commit(&mut p, &mut t);
    assert!(
        events.contains(&Event::KeepShortened { floor: 4 }),
        "{events:?}"
    );
    // Both copies of a META chunk's bitmap page in the newest root go bad.
    let meta: Vec<u64> = p
        .store
        .chunks()
        .iter()
        .filter(|c| c.kind == ChunkKind::Meta)
        .map(|c| c.index)
        .collect();
    let page = meta
        .into_iter()
        .find_map(|i| {
            p.pool_tree
                .get(&mut p.cache, &mut p.store, &space_key(i, 0))
                .unwrap()
        })
        .map(|item| decode_ptr(&item).unwrap())
        .expect("a META chunk with a bitmap page");
    for at in copies(&p, &page) {
        smash(&mut p, at);
    }

    let mut p = reopen(p, Mode::ReadWrite);
    assert!(p.take_events().contains(&Event::SpaceRebuilt));
    assert_eq!(p.space_rebuilt, Some(per), "the rebuild's pages reserved");
    assert_eq!(
        p.store.space().reserved().meta,
        COMMIT_RESERVE + per + p.freed_pages()
    );
    let last = p.last_commit();
    check_rebuilt(&mut p, page, last, "rebuilt at open");
    commit(&mut p, &mut t);
    check_rebuilt(&mut p, page, last, "one commit on");
}

/// The newest root's bitmap page of the chunk holding `o`'s first extent.
fn data_bitmap_page(p: &mut Pool<SimDisk>, v: VolId, o: ObjId) -> BlockPtr {
    let data = p.file_extents(v, o).unwrap()[0].1;
    let chunk = data.addr / p.store.chunks().chunk_blocks();
    let item = p
        .pool_tree
        .get(&mut p.cache, &mut p.store, &space_key(chunk, 0))
        .unwrap()
        .unwrap();
    decode_ptr(&item).unwrap()
}

#[test]
fn a_bitmap_page_gone_bad_is_no_damage() {
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [7; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let o = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.write(v, o, 0, &body(1, 3 * PAGE), S).unwrap();
    p.commit(S).unwrap();
    let page = data_bitmap_page(&mut p, v, o);

    // Read-only, the page goes bad after the open: the bitmap in memory is right; no damage.
    let image = p.disk_mut().image().to_vec();
    let mut q = Pool::open(SimDisk::from_image(image), Mode::ReadOnly).unwrap();
    for at in copies(&q, &page) {
        q.disk_mut().corrupt(at * PAGE + 100, &[0x5A; 16]);
    }
    if crate::format::STAGE6 {
        for at in copies(&p, &page) {
            smash(&mut p, at);
        }
        for pool in [&mut p, &mut q] {
            let state = space_state(pool);
            pool.disk_mut().start_attempts();
            let report = pool.check().unwrap();
            assert!(report.repaired.is_empty() && report.damaged.is_empty());
            assert_eq!(report.replica_faults.len(), 2);
            assert!(report.replica_faults.iter().all(|f| f.pointer == page));
            assert!(!report.is_clean());
            assert_eq!(space_state(pool), state);
            assert!(
                pool.disk_mut()
                    .take_attempts()
                    .iter()
                    .all(|op| matches!(op, crate::sim::Attempt::Read(..)))
            );
        }
        return;
    }
    clean(&mut q, "read-only, the page gone bad");

    // Read-write: no damage, and the next commit writes the page again.
    for at in copies(&p, &page) {
        smash(&mut p, at);
    }
    clean(&mut p, "the page gone bad");
    let per = pages(p.store.chunks().chunk_blocks());
    assert_eq!(
        p.store.space().reserved().meta,
        COMMIT_RESERVE + per + p.freed_pages()
    );
    clean(&mut p, "the page gone bad, checked again");
    p.commit(2 * S).unwrap();
    assert_eq!(p.overruns(), 0);
    clean(&mut p, "one commit on");
    let mut p = reopen(p, Mode::ReadWrite);
    assert!(
        !p.take_events().contains(&Event::SpaceRebuilt),
        "the bad page was not written again"
    );
    clean(&mut p, "reopened");
}

#[test]
fn unreadable_is_not_corrupt() {
    let item = |path: &[u8], o: ObjId, what| DamagedItem {
        volume: String::from("home"),
        path: Some(path.to_vec()),
        obj: Some(o),
        what,
    };
    // A file's data block (one copy) the disk cannot read: `Unreadable`, not `Checksum`.
    let (mut p, v, files) = populated();
    let o = p
        .create(v, ROOT_OBJ, b"big", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, o, 0, &body(2, 3 * PAGE), S).unwrap();
    p.commit(200 * S).unwrap();
    let data = p.file_extents(v, o).unwrap()[0].1;
    for at in copies(&p, &data) {
        p.disk_mut()
            .fail_reads(at * PAGE, PAGE * u64::from(data.blocks));
    }
    let r = p.check().unwrap();
    assert_eq!(
        r.damaged,
        vec![item(b"big", o, DamageKind::Unreadable)],
        "{}",
        summary(&r)
    );
    assert!(r.leaked == 0 && r.doubly_used == 0, "{}", summary(&r));

    // A volume-tree leaf: both copies a disk error: every item `Unreadable`; one copy a disk
    // error and the other smashed: `Checksum` (a copy read, wrong).
    let (mut p, v, _) = populated();
    let leaf = p
        .vol_blocks(v)
        .unwrap()
        .into_iter()
        .find(|b| b.level == 0)
        .unwrap();
    let at = copies(&p, &leaf);
    let image = p.disk_mut().image().to_vec();
    for &a in &at {
        p.disk_mut().fail_reads(a * PAGE, PAGE);
    }
    let r = p.check().unwrap();
    assert!(!r.damaged.is_empty(), "{}", summary(&r));
    assert!(
        r.damaged
            .iter()
            .all(|d| d.volume == "home" && d.what == DamageKind::Unreadable),
        "{}",
        summary(&r)
    );
    let unreadable = r.damaged.clone();
    let mut p = Pool::open(SimDisk::from_image(image), Mode::ReadWrite).unwrap();
    smash(&mut p, at[1]);
    p.disk_mut().fail_reads(at[0] * PAGE, PAGE);
    let r = p.check().unwrap();
    let checksum: Vec<DamagedItem> = unreadable
        .iter()
        .map(|d| DamagedItem {
            what: DamageKind::Checksum,
            ..d.clone()
        })
        .collect();
    assert_eq!(r.damaged, checksum, "{}", summary(&r));

    // One copy a disk error, the other good: repaired (the write clears the bad spot), and
    // read-only listed without a write.
    let (mut p, v, files2) = populated();
    let leaf = p
        .vol_blocks(v)
        .unwrap()
        .into_iter()
        .find(|b| b.level == 0)
        .unwrap();
    let at = copies(&p, &leaf);
    p.disk_mut().fail_reads(at[0] * PAGE, PAGE);
    if crate::format::STAGE6 {
        for (mut pool, replica) in [
            (
                Pool::open(
                    SimDisk::from_image(p.disk_mut().image().to_vec()),
                    Mode::ReadOnly,
                )
                .unwrap(),
                1,
            ),
            (p, 0),
        ] {
            pool.disk_mut().fail_reads(at[replica] * PAGE, PAGE);
            let before = pool.disk_mut().writes();
            for _ in 0..2 {
                let r = pool.check().unwrap();
                assert!(!r.is_clean());
                assert!(r.repaired.is_empty() && r.damaged.is_empty());
                assert_eq!(r.replica_faults.len(), 1);
                let found = r.replica_faults[0];
                assert_eq!(found.pointer, leaf);
                assert_eq!(found.fault.physical, at[replica]);
                assert_eq!(found.fault.what, DamageKind::Unreadable);
                assert_eq!(pool.disk_mut().writes(), before);
            }
        }
        return;
    }
    let r = clean(&mut p, "one copy a disk error");
    assert_eq!(r.repaired, vec![leaf.addr]);
    let r = clean(&mut p, "repaired");
    assert!(r.repaired.is_empty(), "{}", summary(&r));
    p.disk_mut().fail_reads(at[1] * PAGE, PAGE);
    p.take_events();
    let image = p.disk_mut().image().to_vec();
    let mut q = Pool::open(SimDisk::from_image(image), Mode::ReadOnly).unwrap();
    q.disk_mut().fail_reads(at[1] * PAGE, PAGE);
    let w0 = q.disk_mut().writes();
    let r = clean(&mut q, "read-only, one copy a disk error");
    assert_eq!(r.repaired, vec![leaf.addr]);
    assert_eq!(q.disk_mut().writes(), w0);
    let _ = (files, files2);
}

/// The DATA chunks' bit vectors and the reservation: what a refused rebuild leaves as it was.
fn space_state(p: &Pool<SimDisk>) -> (Vec<Vec<u8>>, Need) {
    let s = p.store.space();
    let bits = p
        .store
        .chunks()
        .iter()
        .map(|c| s.bitmap(c.index).unwrap().to_vec())
        .collect();
    (bits, s.reserved())
}

/// R25 (I-2; the final review's probe): a volume leaf the disk cannot read (both copies `Io`,
/// often a passing fault) at an open that rebuilds a bitmap must not free the data below it.
/// The open holds the chunk whose page did not read fully used instead (`SpaceHeld`): new data
/// goes elsewhere, and once the disk reads again every block of the file is still its own.
#[test]
fn an_unreadable_leaf_never_frees_what_is_below_it() {
    let mut p = Pool::format(SimDisk::new(64 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let a = p.create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, S).unwrap();
    for i in 0..300u64 {
        p.write(v, a, i * 2 * PAGE, &body(i, PAGE), S).unwrap();
        if i % 20 == 19 {
            p.commit(S + i).unwrap();
        }
    }
    p.commit(2 * S).unwrap();
    let want = contents(&mut p, v, a).unwrap();
    let w = p
        .create_volume("other", [2; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    // The older roots that reach older copies of the leaves go: only the newest reaches them.
    for c in 0..80u64 {
        p.commit(10 * S + c * 10 * S).unwrap();
    }
    clean(&mut p, "before");
    // A leaf of the volume tree holding more than ten of `a`'s extents.
    let leaf = p
        .vol_blocks(v)
        .unwrap()
        .into_iter()
        .filter(|b| b.level == 0)
        .find(|b| {
            let node = p.store.read(b).unwrap();
            match crate::btree::decode_node(
                &node,
                b,
                crate::volume::tree_id(v.0).unwrap(),
                None,
                None,
            ) {
                Ok(Node::Leaf { items, .. }) => {
                    items
                        .iter()
                        .filter(|(k, _)| k.ty == crate::format::TY_EXTENT)
                        .count()
                        > 10
                }
                _ => false,
            }
        })
        .unwrap();
    let ext: Vec<BlockPtr> = p
        .file_extents(v, a)
        .unwrap()
        .into_iter()
        .map(|(_, e)| e)
        .collect();
    // The DATA chunk's bitmap page of the file's first extent.
    let cb = p.store.chunks().chunk_blocks();
    let chunk = ext[0].addr / cb;
    let item = p
        .pool_tree
        .get(&mut p.cache, &mut p.store, &space_key(chunk, 0))
        .unwrap()
        .unwrap();
    let page = decode_ptr(&item).unwrap();
    let leaf_at = copies(&p, &leaf);
    let page_at = copies(&p, &page);
    let image = p.into_disk().image().to_vec();
    let mut disk = SimDisk::from_image(image);
    for &at in leaf_at.iter().chain(&page_at) {
        disk.fail_reads(at * PAGE, PAGE);
    }
    if crate::format::STAGE6 {
        super::pool::assert_ownership_refused(&mut disk);
        // Restore reads without changing the image. Every extent is intact.
        let mut p =
            Pool::open(SimDisk::from_image(disk.image().to_vec()), Mode::ReadWrite).unwrap();
        assert_eq!(contents(&mut p, v, a).unwrap(), want);
        clean(&mut p, "the disk reads again");
        return;
    }
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let events = p.take_events();
    assert!(events.contains(&Event::SpaceHeld { chunk }), "{events:?}");
    assert!(!events.contains(&Event::SpaceRebuilt), "{events:?}");
    let bits = p.store.space().bitmap(chunk).unwrap().to_vec();
    let free: Vec<u64> = ext
        .iter()
        .filter(|e| e.addr / cb == chunk)
        .filter(|e| {
            let off = e.addr % cb;
            bits[(off / 8) as usize] & (1 << (off % 8)) == 0
        })
        .map(|e| e.addr)
        .collect();
    assert!(free.is_empty(), "freed below an unreadable leaf: {free:?}");
    // The check names the leaf, and leaves the held chunk out of the comparison.
    let r = p.check().unwrap();
    assert!(
        !r.damaged.is_empty()
            && r.damaged.iter().all(|d| d.what == DamageKind::Unreadable)
            && r.doubly_used == 0
            && r.leaked == 0,
        "{}",
        summary(&r)
    );
    // New data, over many commits: none of it lands in the held chunk.
    let b = p
        .create(w, ROOT_OBJ, b"b", ObjKind::File, ROOT, 3000 * S)
        .unwrap();
    for i in 0..20u64 {
        p.write(w, b, i * 30 * PAGE, &body(i, 30 * PAGE), 3000 * S)
            .unwrap();
        p.commit(3000 * S + i).unwrap();
    }
    assert!(
        p.file_extents(w, b)
            .unwrap()
            .iter()
            .all(|(_, e)| e.addr / cb != chunk)
    );
    assert_eq!(p.store.space().bitmap(chunk).unwrap(), &bits[..]);
    let image = p.into_disk().image().to_vec();
    // The disk reads again: the file is whole, and the pool clean.
    let mut p = Pool::open(SimDisk::from_image(image), Mode::ReadWrite).unwrap();
    assert_eq!(contents(&mut p, v, a).unwrap(), want);
    clean(&mut p, "the disk reads again");
    let mut p = reopen(p, Mode::ReadWrite);
    clean(&mut p, "reopened");
}

/// R25: what the disk cannot read is not known to be free. A rebuild on demand that meets a node
/// it cannot read (every copy `Io`) refuses with `Disk(Io)`, nothing changed; once the disk
/// reads again it rebuilds. Neither checksum failure nor I/O failure proves
/// the blocks below the missing node are free (Stage 5 B, superseding R22).
#[test]
fn a_rebuild_refuses_what_it_cannot_read() {
    let (mut p, v, _) = populated();
    let leaf = p
        .vol_blocks(v)
        .unwrap()
        .into_iter()
        .find(|b| b.level == 0)
        .unwrap();
    let at = copies(&p, &leaf);
    let image = p.disk_mut().image().to_vec();
    for &a in &at {
        p.disk_mut().fail_reads(a * PAGE, PAGE);
    }
    let before = space_state(&p);
    assert_eq!(p.rebuild_space(), Err(Error::Disk(crate::DiskError::Io)));
    assert!(!p.is_failed());
    assert_eq!(space_state(&p), before, "a refused rebuild changes nothing");
    assert!(p.take_events().is_empty());
    let mut p = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadWrite).unwrap();
    p.rebuild_space().unwrap();
    clean(&mut p, "rebuilt, the disk reading again");
    // Both copies smashed. Preserve every allocation and reservation.
    let mut p = Pool::open(SimDisk::from_image(image), Mode::ReadWrite).unwrap();
    for &a in &at {
        smash(&mut p, a);
    }
    let before = space_state(&p);
    assert!(matches!(p.rebuild_space(), Err(Error::Damaged(_))));
    assert_eq!(space_state(&p), before);
}

/// R25: a kept root whose slot the disk cannot read (both ring copies `Io`) is `Unreadable`, not
/// `Checksum`: it is kept and cannot be walked, so nothing it may reach counts as leaked, and a
/// rebuild on demand refuses (`Disk(Io)`), nothing changed.
#[test]
fn an_unreadable_kept_slot_is_not_corrupt() {
    use crate::ring::{COPIES, RING_SLOTS, slot_block};
    let (mut p, v, files) = populated();
    // Older roots that reach blocks the newest does not.
    let mut t = 300 * S;
    for c in 0..3u64 {
        for &(o, _) in files.iter().take(4) {
            p.write(v, o, 0, &body(c + 50, 2 * PAGE), t).unwrap();
        }
        p.commit(t).unwrap();
        t += S;
    }
    clean(&mut p, "before");
    let kept = p.kept_roots();
    let old = kept[kept.len() - 3].commit;
    let n = p.label.pool_blocks;
    for copy in 0..COPIES {
        for pos in 0..RING_SLOTS {
            if p.ring.get(copy, pos).is_some_and(|h| h.commit == old) {
                p.disk_mut()
                    .fail_reads(slot_block(n, copy, pos) * PAGE, PAGE);
            }
        }
    }
    let r = p.check().unwrap();
    assert_eq!(
        r.damaged,
        vec![DamagedItem {
            volume: String::new(),
            path: None,
            obj: None,
            what: DamageKind::Unreadable,
        }],
        "{}",
        summary(&r)
    );
    assert!(r.leaked == 0 && r.doubly_used == 0, "{}", summary(&r));
    let before = space_state(&p);
    assert_eq!(p.rebuild_space(), Err(Error::Disk(crate::DiskError::Io)));
    assert_eq!(space_state(&p), before, "a refused rebuild changes nothing");
}

/// M-1: a DATA chunk with no `TY_SPACE` pages was read as all free (its data could be written
/// over). It is a chunk whose bitmap did not read (R20): rebuilt by a read-write open, left out
/// of the comparison read-only.
#[test]
fn a_data_chunk_without_pages_is_not_free() {
    let mut p = Pool::format(SimDisk::new(32 * MIB), &opts(0)).unwrap();
    let v = p
        .create_volume("home", [8; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let o = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    p.write(v, o, 0, &body(1, 20 * PAGE), S).unwrap();
    p.commit(S).unwrap();
    let want = contents(&mut p, v, o).unwrap();
    let cb = p.store.chunks().chunk_blocks();
    let chunk = p.file_extents(v, o).unwrap()[0].1.addr / cb;
    // The chunk's pages go from the pool tree (what a damaged or hostile tree may hold).
    for pg in 0..pages(cb) {
        p.pool_tree
            .remove(&mut p.cache, &mut p.store, &space_key(chunk, pg))
            .unwrap()
            .unwrap();
    }
    p.commit(2 * S).unwrap();
    let image = p.into_disk().image().to_vec();

    let mut q = Pool::open(SimDisk::from_image(image.clone()), Mode::ReadOnly).unwrap();
    clean(&mut q, "read-only, a DATA chunk without pages");
    assert_eq!(contents(&mut q, v, o).unwrap(), want);

    let mut p = Pool::open(SimDisk::from_image(image), Mode::ReadWrite).unwrap();
    assert!(p.take_events().contains(&Event::SpaceRebuilt));
    clean(&mut p, "a DATA chunk without pages, rebuilt");
    let o2 = p.create(v, ROOT_OBJ, b"g", ObjKind::File, ROOT, S).unwrap();
    p.write(v, o2, 0, &body(2, 40 * PAGE), S).unwrap();
    p.commit(3 * S).unwrap();
    assert_eq!(contents(&mut p, v, o).unwrap(), want);
    clean(&mut p, "written after the rebuild");
    let mut p = reopen(p, Mode::ReadWrite);
    assert!(!p.take_events().contains(&Event::SpaceRebuilt));
    clean(&mut p, "reopened");
}
