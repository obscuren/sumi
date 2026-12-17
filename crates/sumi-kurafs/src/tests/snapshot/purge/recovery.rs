//! Write oracle for the K recovery review. Deliberately restricted to a
//! SimDisk and a single live unlink. The test owns the immutable manifest
//! across cuts. No guest or host path can execute this experiment.
use super::*;
use crate::{
    format::history::{clear_fence, fence_blocks},
    ring::RING_SLOTS,
    tests::pool::{commits, verify_with_history},
};
use std::collections::{BTreeMap, BTreeSet};

type Block = [u8; BLOCK];
type Set = BTreeSet<u64>;
type Image = BTreeMap<u64, Block>;

fn block(d: &mut SimDisk, at: u64) -> Result<Block, DiskError> {
    let mut b = [0; BLOCK];
    d.read(at * PAGE, &mut b)?;
    Ok(b)
}
fn step(d: &mut SimDisk, at: u64, b: &Block) -> Result<(), DiskError> {
    d.write(at * PAGE, b)?;
    d.flush()?;
    if &block(d, at)? != b {
        return Err(DiskError::Io);
    }
    Ok(())
}
const TRAILER: usize = BLOCK - SECTOR;

// All changed bytes, including the seal, fit in the final sector.
// A different sector or a noncanonical trailer is a hard failure.
fn fence_step(d: &mut SimDisk, at: u64, b: &Block) -> Result<(), DiskError> {
    d.write(at * PAGE + TRAILER as u64, &b[TRAILER..])?;
    d.flush()?;
    if &block(d, at)? != b {
        return Err(DiskError::Io);
    }
    Ok(())
}

fn transitional_slot(found: &Block, old: &Block, new: &Block) -> bool {
    found
        .as_chunks::<SECTOR>()
        .0
        .iter()
        .zip(old.as_chunks::<SECTOR>().0)
        .zip(new.as_chunks::<SECTOR>().0)
        .all(|((actual, before), after)| actual == before || actual == after)
}

struct Manifest {
    n: u64,
    old: Image,
    new: Image,
    quarantine: Set,
    signature: [u8; 32],
    generation: u64,
    survivor: ObjId,
    vol: VolId,
}

impl Manifest {
    fn fixture() -> (Self, SimDisk) {
        let mut p = fresh();
        let (vol, id) = add(&mut p, 1, VolumeKind::File);
        p.write(vol, id, 0, &[0x91; BLOCK], S).unwrap();
        let survivor = p
            .create(vol, ROOT_OBJ, b"sibling", ObjKind::File, ROOT, S)
            .unwrap();
        p.write(vol, survivor, 0, b"not selected", S).unwrap();
        p.commit(S).unwrap();
        let mut d = p.into_disk();
        let mut p = Pool::open(SimDisk::from_image(d.image().to_vec()), Mode::ReadWrite).unwrap();
        let n = d.size() / PAGE;
        let (old_used, _) = allocated(&p);
        let mut quarantine = Set::new();
        for ptr in p
            .vol_blocks(vol)
            .unwrap()
            .into_iter()
            .chain(p.vol_data(vol).unwrap())
        {
            quarantine.extend(copies(&p, &ptr));
        }
        assert_eq!(quarantine.len(), 3);
        assert_eq!(
            crate::purge::inspect(&mut d, "v1", "a")
                .unwrap()
                .candidate_blocks(),
            quarantine.len()
        );
        let before = verify_with_history(&mut d);
        assert!(quarantine.is_subset(&before));
        let mut old = Image::new();
        for copy in 0..2 {
            for pos in 0..RING_SLOTS {
                let at = slot_block(n, copy, pos);
                old.insert(at, block(&mut d, at).unwrap());
            }
        }
        // Generate the COW candidate in isolation. Transfer only writes
        // disjoint from all original allocations. Do not copy its ring.
        p.disk_mut().start_trace();
        p.unlink(vol, ROOT_OBJ, b"a", S).unwrap();
        let generation = p.commit(2 * S).unwrap();
        let mut candidate = p.into_disk();
        for op in candidate.take_trace() {
            if let Step::Write { off, bytes } = op {
                assert_eq!(off % PAGE, 0);
                assert_eq!(bytes.len() % BLOCK, 0);
                for (i, b) in bytes.as_chunks::<BLOCK>().0.iter().enumerate() {
                    let at = off / PAGE + i as u64;
                    if old.contains_key(&at) {
                        continue;
                    }
                    assert!(!old_used.contains(&at) && !before.contains(&at));
                    assert!(at > 75 && at < n - 76);
                    d.write(at * PAGE, b).unwrap();
                }
            }
        }
        d.flush().unwrap();
        let mut new = Image::new();
        for &at in old.keys() {
            let final_slot = (0..2).any(|copy| at == slot_block(n, copy, recent_pos(generation)));
            let b = if final_slot {
                block(&mut candidate, at).unwrap()
            } else {
                [0; BLOCK]
            };
            new.insert(at, b);
            step(&mut candidate, at, &b).unwrap();
        }
        let after = verify_with_history(&mut candidate);
        assert!(quarantine.is_disjoint(&after));
        let mut h = blake3::Hasher::new();
        for (&at, v) in &old {
            h.update(&at.to_le_bytes());
            h.update(v);
            h.update(&new[&at]);
        }
        for at in &quarantine {
            h.update(&at.to_le_bytes());
        }
        let signature = *h.finalize().as_bytes();
        (
            Self {
                n,
                old,
                new,
                quarantine,
                signature,
                generation,
                survivor,
                vol,
            },
            d,
        )
    }
    fn active(&self, at: u64) -> Block {
        let mut b = clear_fence(opts(0).pool_uuid, at);
        b[TRAILER..TRAILER + 8].copy_from_slice(&self.generation.to_le_bytes());
        b[TRAILER + 8..TRAILER + 40].copy_from_slice(&self.signature);
        let digest = blake3::hash(&b[..BLOCK - 32]);
        b[BLOCK - 32..].copy_from_slice(digest.as_bytes());
        b
    }
    fn run(&self, d: &mut SimDisk, start: bool) -> Result<(), DiskError> {
        let [a, b] = fence_blocks(self.n);
        let mut count = 0;
        for at in [a, b] {
            let actual = block(d, at)?;
            if actual == self.active(at) {
                count += 1;
            } else if actual != clear_fence(opts(0).pool_uuid, at) {
                return Err(DiskError::Io);
            }
        }
        if count == 0 && !start {
            return Ok(());
        }
        let (mut original, mut published) = (true, true);
        for (&at, old) in &self.old {
            let found = block(d, at)?;
            let new = self.new[&at];
            if found != *old
                && found != new
                && (count != 2 || !transitional_slot(&found, old, &new))
            {
                return Err(DiskError::Io);
            }
            original &= found == *old;
            published &= found == new;
        }
        if count < 2 {
            if original {
                for at in [a, b] {
                    fence_step(d, at, &self.active(at))?;
                }
            } else if count != 1 || !published {
                return Err(DiskError::Io);
            }
        }
        if !published {
            for empty in [false, true] {
                for (&at, data) in &self.new {
                    if (*data == [0; BLOCK]) == empty && block(d, at)? != *data {
                        step(d, at, data)?;
                    }
                }
            }
        }
        for (&at, data) in &self.new {
            if block(d, at)? != *data {
                return Err(DiskError::Io);
            }
        }
        if !published || count == 2 {
            for at in [a, b] {
                if block(d, at)? != self.active(at) {
                    return Err(DiskError::Io);
                }
            }
            for &at in &self.quarantine {
                step(d, at, &[0; BLOCK])?;
            }
        }
        for &at in &self.quarantine {
            if block(d, at)? != [0; BLOCK] {
                return Err(DiskError::Io);
            }
        }
        for at in [a, b] {
            fence_step(d, at, &clear_fence(opts(0).pool_uuid, at))?;
        }
        Ok(())
    }
    fn verify(&self, d: &mut SimDisk) {
        let writes = d.writes();
        let Ok(mut p) = Pool::open(&mut *d, Mode::ReadOnly) else {
            for commit in 0..=self.generation {
                for mode in [Mode::ReadOnly, Mode::ReadWrite] {
                    assert!(Pool::open_at(&mut *d, commit, mode).is_err());
                }
            }
            assert_eq!(d.writes(), writes);
            return;
        };
        assert!(p.check().unwrap().is_clean());
        let mut buf = [0; 12];
        p.read(self.vol, self.survivor, 0, &mut buf).unwrap();
        assert_eq!(&buf, b"not selected");
        let id = p.lookup(self.vol, ROOT_OBJ, b"a").unwrap();
        if p.last_commit() == self.generation {
            assert_eq!(id, None);
            assert_eq!(commits(&p), [self.generation]);
            drop(p);
            for at in &self.quarantine {
                assert_eq!(block(d, *at).unwrap(), [0; BLOCK]);
            }
        } else {
            assert_eq!(p.last_commit() + 1, self.generation);
            let mut bytes = [0; BLOCK];
            p.read(self.vol, id.unwrap(), 0, &mut bytes).unwrap();
            assert_eq!(bytes, [0x91; BLOCK]);
        }
    }
}

#[test]
fn durable_manifest_restart_of_saved_data_and_inline_replacement() {
    manifest_restart_with_copies(1);
    if crate::format::STAGE6 {
        manifest_restart_with_copies(2);
    }
}

fn manifest_restart_with_copies(count: u8) {
    use crate::purge::{Authorized, resume};
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.vol_mut(v).unwrap().room.copies = count;
    p.write(v, f, 0, &[0x76; BLOCK], S).unwrap();
    let keep = p
        .create(v, ROOT_OBJ, b"sibling", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, keep, 0, b"survivor", S).unwrap();
    let original = save(&mut p, v, 22);
    let ptr = p.file_extents(v, f).unwrap()[0].1;
    let at = copies(&p, &ptr);
    assert_eq!(at.len(), usize::from(count));
    p.unlink(v, ROOT_OBJ, b"a", S).unwrap();
    let f = p.create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, S).unwrap();
    p.write(v, f, 0, b"inline-private", S).unwrap();
    p.commit(S).unwrap();
    let prior = p.last_commit();
    let r = p.review_purge("v1", "a").unwrap();
    let mut op = [37; 16];
    op[..8].copy_from_slice(&prior.to_le_bytes());
    let mut replay = SimDisk::from_image(p.disk_mut().image().to_vec());
    let before = verify_with_history(&mut replay);
    p.disk_mut().start_trace();
    let after = p
        .purge_authorized(Authorized {
            volume: "v1",
            path: "a",
            review: &r,
            actor: 501,
            op,
            now: S,
            request_hash: [39; 32],
        })
        .unwrap();
    assert_eq!(p.notice(501), None);
    let mut disk = p.into_disk();
    let trace = disk.take_trace();
    let mut rng = Rng::new(0x51df);
    let mut interrupted = 0;
    let mut checked_manifest = false;
    for (i, s) in trace.iter().enumerate() {
        replay.replay(s);
        let mut cut = replay.power_cut(&mut rng);
        if Pool::open(&mut cut, Mode::ReadOnly).is_err() {
            interrupted += 1;
            if !checked_manifest {
                let mut damaged = SimDisk::from_image(cut.image().to_vec());
                let guards = fence_blocks(damaged.size() / PAGE);
                let mut checked = false;
                for g in guards {
                    let marker = block(&mut damaged, g).unwrap();
                    let at = crate::format::rd64(&marker, TRAILER + 8);
                    if at == 0 {
                        continue;
                    }
                    damaged.corrupt(at * PAGE + 7, &[1]);
                    checked = true;
                    break;
                }
                assert!(checked);
                let writes = damaged.writes();
                assert!(resume(&mut damaged).is_err());
                assert_eq!(damaged.writes(), writes);
                assert!(Pool::open(&mut damaged, Mode::ReadWrite).is_err());
                checked_manifest = true;
            }
            cut.arm_cut_after((i % 8) as u64);
            let _ = resume(&mut cut);
            cut = cut.power_cut(&mut rng);
        }
        resume(&mut cut).unwrap_or_else(|e| panic!("step {i} {e:?}"));
        let mut p = Pool::open(&mut cut, Mode::ReadWrite).unwrap();
        clean(&mut p, "resumed");
        let mut b = [0; 8];
        p.read(v, keep, 0, &mut b).unwrap();
        assert_eq!(&b, b"survivor");
        let id = p.snapshots(v).unwrap()[0].id;
        let reader = p.open_snapshot(id).unwrap();
        if p.last_commit() == prior {
            assert_eq!(id, original);
            assert_eq!(p.lookup(v, ROOT_OBJ, b"a").unwrap(), Some(f));
        } else {
            assert_eq!(p.last_commit(), after);
            assert_ne!(id, original);
            assert_eq!(p.snapshot_lookup(&reader, ROOT_OBJ, b"a").unwrap(), None);
            assert_eq!(p.lookup(v, ROOT_OBJ, b"a").unwrap(), None);
            assert!(p.outcome(op, 501 | (1 << 32), &[39; 32]).unwrap().is_some());
            drop(p);
            for &b in &at {
                assert!(before.contains(&b));
                assert_eq!(block(&mut cut, b).unwrap(), [0; BLOCK]);
            }
        }
    }
    assert!(interrupted > 1);
    let used = verify_with_history(&mut disk);
    assert!(at.iter().all(|b| !used.contains(b)));
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let id = p.create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, S).unwrap();
    p.write(v, id, 0, &[0xbd; BLOCK], S).unwrap();
    p.commit(S).unwrap();
    let mut d = p.into_disk();
    assert!(!resume(&mut d).unwrap());
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    let mut b = [0; BLOCK];
    p.read(v, id, 0, &mut b).unwrap();
    assert_eq!(b, [0xbd; BLOCK]);
}

#[test]
fn crash_reentry_and_exclusive_write_trace() {
    let (m, mut d) = Manifest::fixture();
    let mut replay = SimDisk::from_image(d.image().to_vec());
    d.start_trace();
    m.run(&mut d, true).unwrap();
    m.verify(&mut d);
    let trace = d.take_trace();
    let mut rng = Rng::new(0x5bac);
    for (i, op) in trace.iter().enumerate() {
        if let Step::Write { off, bytes } = op {
            let at = off / PAGE;
            assert!(
                m.new.contains_key(&at)
                    || fence_blocks(m.n).contains(&at)
                    || m.quarantine.contains(&at)
            );
            if fence_blocks(m.n).contains(&at) {
                assert_eq!(bytes.len(), SECTOR);
                assert_eq!(off % PAGE, TRAILER as u64);
            } else {
                assert_eq!(bytes.len(), BLOCK);
                assert_eq!(off % PAGE, 0);
            }
        }
        replay.replay(op);
        for mut cut in [
            SimDisk::from_image(replay.image().to_vec()),
            replay.power_cut(&mut rng),
        ] {
            m.verify(&mut cut);
            let mut second = SimDisk::from_image(cut.image().to_vec());
            second.arm_cut_after((i % 5) as u64);
            let _ = m.run(&mut second, false);
            let mut restart = second.power_cut(&mut rng);
            m.verify(&mut restart);
            m.run(&mut restart, false).unwrap();
            m.verify(&mut restart);
            assert!(Pool::open(&mut restart, Mode::ReadOnly).is_ok());
            m.run(&mut cut, false).unwrap();
            assert!(Pool::open(&mut cut, Mode::ReadOnly).is_ok());
            m.verify(&mut cut);
        }
    }
}

#[test]
fn each_sector_must_match_the_manifest_for_that_exact_slot() {
    let (m, mut d) = Manifest::fixture();
    let [a, b] = fence_blocks(m.n);
    for at in [a, b] {
        assert_eq!(
            m.active(at)[..TRAILER],
            clear_fence(opts(0).pool_uuid, at)[..TRAILER]
        );
        fence_step(&mut d, at, &m.active(at)).unwrap();
    }
    let mut tested = 0;
    for (&at, old) in &m.old {
        let new = m.new[&at];
        if old == &new {
            continue;
        }
        tested += 1;
        for mask in 0..256 {
            let mut torn = *old;
            for (i, (sector, replacement)) in torn
                .as_chunks_mut::<SECTOR>()
                .0
                .iter_mut()
                .zip(new.as_chunks::<SECTOR>().0)
                .enumerate()
            {
                if mask & (1 << i) != 0 {
                    *sector = *replacement
                }
            }
            assert!(transitional_slot(&torn, old, &new));
            // A byte outside either approved image must never be treated as
            // a torn sector, even with both valid active fences.
            torn[SECTOR * 5 + 23] ^= 0x70;
            assert!(!transitional_slot(&torn, old, &new));
        }
        let mut broken = *old;
        broken[SECTOR * 5 + 23] ^= 0x70;
        step(&mut d, at, &broken).unwrap();
        let writes = d.writes();
        assert!(m.run(&mut d, false).is_err());
        assert_eq!(d.writes(), writes);
        m.verify(&mut d);
        step(&mut d, at, old).unwrap();
    }
    assert!(tested >= 4);
    let old = block(&mut d, a).unwrap();
    d.corrupt(a * PAGE + TRAILER as u64, &[1]);
    let writes = d.writes();
    assert!(m.run(&mut d, false).is_err());
    assert_eq!(d.writes(), writes);
    m.verify(&mut d);
    fence_step(&mut d, a, &old).unwrap();
    m.run(&mut d, false).unwrap();
    m.verify(&mut d);
}

#[test]
fn a_refusing_device_or_unreadable_position_cannot_report_success() {
    let (m, d) = Manifest::fixture();
    let [a, b] = fence_blocks(m.n);
    for &at in [a, b]
        .iter()
        .chain(m.quarantine.iter())
        .chain(m.new.keys().filter(|at| m.new[at] != m.old[at]))
    {
        let mut image = SimDisk::from_image(d.image().to_vec());
        image.fail_writes(at * PAGE, PAGE);
        assert!(m.run(&mut image, true).is_err());
        m.verify(&mut image);
        image.heal_writes();
        m.run(&mut image, false).unwrap();
        m.verify(&mut image);
    }
    for at in [a, b, slot_block(m.n, 0, 68), slot_block(m.n, 1, 63)] {
        let mut image = SimDisk::from_image(d.image().to_vec());
        image.fail_reads(at * PAGE, PAGE);
        let writes = image.writes();
        assert!(m.run(&mut image, true).is_err());
        assert_eq!(writes, image.writes());
    }
    let mut first = SimDisk::from_image(d.image().to_vec());
    first.start_trace();
    m.run(&mut first, true).unwrap();
    let flushes = first
        .take_trace()
        .iter()
        .filter(|s| matches!(s, Step::Flush))
        .count();
    for i in 0..flushes {
        let mut fail = SimDisk::from_image(d.image().to_vec());
        fail.fail_flush_after(i as u64);
        assert!(m.run(&mut fail, true).is_err());
        let mut restart = fail.power_cut(&mut Rng::new(0x5bcc + i as u64));
        m.verify(&mut restart);
        m.run(&mut restart, false).unwrap();
        assert!(Pool::open(&mut restart, Mode::ReadOnly).is_ok());
        m.verify(&mut restart);
    }
}

#[test]
fn loss_of_reply_and_reuse_never_replay_quarantine() {
    let (m, mut d) = Manifest::fixture();
    m.run(&mut d, true).unwrap();
    m.verify(&mut d);
    let mut p = Pool::open(d, Mode::ReadWrite).unwrap();
    let f = p
        .create(m.vol, ROOT_OBJ, b"a", ObjKind::File, ROOT, S)
        .unwrap();
    let mut reuse = false;
    for i in 1..=140 {
        p.write(m.vol, f, 0, &[i; BLOCK], u64::from(i) * S).unwrap();
        p.commit(u64::from(i) * S).unwrap();
        let ptr = p.file_extents(m.vol, f).unwrap()[0].1;
        if copies(&p, &ptr).iter().any(|at| m.quarantine.contains(at)) {
            reuse = true;
            let mut d = p.into_disk();
            let writes = d.writes();
            m.run(&mut d, false).unwrap();
            assert!(m.run(&mut d, true).is_err());
            assert_eq!(d.writes(), writes);
            let mut reopened = Pool::open(d, Mode::ReadWrite).unwrap();
            let mut buf = [0; BLOCK];
            reopened.read(m.vol, f, 0, &mut buf).unwrap();
            assert_eq!(buf, [i; BLOCK]);
            break;
        }
    }
    assert!(reuse);
}
