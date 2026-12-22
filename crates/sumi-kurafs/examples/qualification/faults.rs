//! C01 host samples, selected K3 boundaries and the C06 loss control.
//! Offsets are bytes relative to this in-memory pool or to the named file.
use super::*;
use sumi_kurafs::{RepairProgress, RepairWorker};

#[derive(Debug, Copy, Clone, PartialEq)]
pub(super) enum Cut {
    Write(usize, usize), // flushes already completed, writes since then
    Flush(usize),        // one-based
    LostReply,
}

impl Disk for Device {
    fn size(&self) -> u64 {
        self.disk.borrow().size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.borrow_mut().read(off, buf)
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        assert!(self.writer);
        if self.cut.is_some() {
            println!("qualification disk_write offset={off} bytes={}", buf.len());
        }
        if self.cut == Some(Cut::Write(self.flushes, self.writes)) {
            self.cut = None;
            return Err(DiskError::Gone);
        }
        self.writes += 1;
        self.disk.borrow_mut().write(off, buf)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        assert!(self.writer);
        self.writes = 0;
        self.flushes += 1;
        if self.cut == Some(Cut::Flush(self.flushes)) {
            self.cut = None;
            return Err(DiskError::Io);
        }
        self.disk.borrow_mut().flush()?;
        // Reply lost after the slot reached stable storage. The new state
        // is mandatory here even though the engine saw an error.
        if self.cut == Some(Cut::LostReply) && self.flushes == 2 {
            self.cut = None;
            return Err(DiskError::Gone);
        }
        Ok(())
    }
}

fn loss_control(f: &mut Fixture) {
    let mut next = f.model.clone();
    let mut p = Pool::open(
        SimDisk::from_image(f.disk.image().to_vec()),
        Mode::ReadWrite,
    )
    .unwrap();
    next.patch(&mut p, &mut Rng::new(SEED), true);
    let ack = p.commit(11).unwrap();
    next.verify(&mut Pool::open(p.into_disk(), Mode::ReadOnly).unwrap());
    // Simulate a disk rolling back *after* success. The stale image itself
    // passes check. Only the expected-byte comparison can reject it here.
    let mut stale = Pool::open(&mut f.disk, Mode::ReadOnly).unwrap();
    f.model.verify(&mut stale);
    assert!(
        !next.matches(&mut stale, false),
        "missed a lost durable write"
    );
    println!("qualification lost_acknowledged_change=detected commit={ack}");
}

// Three independently selected target sets, BLOCK offsets per set and
// 255 nonzero XORs per offset, without replacement across the campaign.
fn damage(f: &mut Fixture, image: u64) {
    let which = image % 3;
    let offset = (image / 3 + SEED) % BLOCK as u64;
    let xor = u8::try_from(1 + image / (3 * BLOCK as u64)).unwrap();
    let targets = match which {
        0 => &f.copies[..1],
        1 => &f.copies[1..],
        _ => &f.copies[..],
    };
    println!("qualification image={image} replicas={targets:?} offset={offset} xor={xor}");
    let before = f.disk.writes();
    for at in targets {
        f.disk.corrupt(at + offset, &[xor]);
    }
    let mut p = Pool::open(&mut f.disk, Mode::ReadOnly).unwrap();
    let both = targets.len() == 2;
    assert!(f.model.matches(&mut p, both));
    let report = p.check().unwrap();
    assert!(!report.is_clean() && !report.faults_truncated);
    assert_eq!(!report.damaged.is_empty(), both);
    assert_eq!((report.doubly_used, report.leaked), (0, 0));
    let mut found = Vec::new();
    for finding in report.replica_faults {
        assert_eq!(finding.fault.what, DamageKind::Checksum);
        found.push(finding.fault.physical * BLOCK as u64);
    }
    found.sort_unstable();
    found.dedup();
    assert_eq!(found, targets);
    drop(p);
    assert_eq!(f.disk.writes(), before);
    // Undo exactly the injected bits. Never use a repaired image as the
    // next test's starting point. The caller also checks the whole hash.
    for at in targets {
        f.disk.corrupt(at + offset, &[xor]);
    }
}

pub(super) fn repair(pool: &mut Pool<Device>) -> Result<RepairProgress, Error> {
    let mut worker = RepairWorker::default();
    for _ in 0..4096 {
        let turn = worker.step(pool, 64)?;
        if turn != RepairProgress::Checking {
            return Ok(turn);
        }
    }
    panic!("repair stalled");
}

fn crash(pool: Pool<Device>, rng: &mut Rng) -> SimDisk {
    assert!(pool.is_failed());
    let device = pool.into_disk();
    assert!(device.cut.is_none(), "planned interruption never reached");
    let seed = rng.next_u64();
    println!("qualification power_cut seed={seed}");
    device.disk.borrow().power_cut(&mut Rng::new(seed))
}

// Reduce only the live mappings. Neither the saved view nor earlier
// acknowledgements may change content when the protection policy changes.
fn convert(p: &mut Pool<Device>, model: &Model) {
    use sumi_kurafs::protection::{ConversionProgress, ConversionWorker};
    println!("qualification op=quota_pressure_then_convert copies=1");
    model.pressure(p, 14);
    let vol = model.volume;
    p.set_copy_policy(vol, p.copy_policy(vol).unwrap(), 1, true, 15)
        .unwrap();
    let preview = p.preview_conversion(vol).unwrap();
    assert_eq!(preview.remaining_extents, 2);
    p.start_conversion(vol, &preview, [8; 16], true, 16)
        .unwrap();
    let mut worker = ConversionWorker::default();
    for _ in 0..4096 {
        match worker.step(p, vol, 64).unwrap() {
            ConversionProgress::Checking | ConversionProgress::Converted(_) => {}
            ConversionProgress::Complete => {
                let after = p.preview_conversion(vol).unwrap();
                assert_eq!(
                    (after.remaining_extents, after.single),
                    (0, 2 * BLOCK as u64)
                );
                return;
            }
            other => panic!("conversion failed {other:?}"),
        }
    }
    panic!("conversion stalled");
}

// This target is born after the original snapshot and has no other
// owners. Only the simulator contains the test volume and its scratch file.
fn purge_scratch(p: &mut Pool<Device>, vol: VolId) {
    use sumi_kurafs::purge::{Authorized, binding};
    println!("qualification op=purge_scratch");
    let scratch = p
        .create(vol, ROOT_OBJ, b"scratch", ObjKind::File, OWNER, 17)
        .unwrap();
    assert_eq!(p.write(vol, scratch, 0, &[0xA7; BLOCK], 17), Ok(BLOCK));
    p.commit(17).unwrap();
    let review = p.review_purge("test", "scratch").unwrap();
    assert!(review.live && review.points.is_empty() && review.shared_blocks == 0);
    let mut op = [9; 16];
    op[..8].copy_from_slice(&review.newest.to_le_bytes());
    p.purge_authorized(Authorized {
        volume: "test",
        path: "scratch",
        review: &review,
        actor: OWNER.uid,
        op,
        request_hash: binding(b"purge test scratch"),
        now: 18,
    })
    .unwrap();
}

fn sequence(f: &Fixture, sequence: u64) {
    let seed = SEED + sequence + 1;
    let mut rng = Rng::new(seed);
    let cut = match sequence % 5 {
        0 => Cut::Write(0, rng.below(4) as usize),
        1 => Cut::Flush(2),
        2 => Cut::LostReply,
        3 => Cut::Write(1, rng.below(2) as usize),
        _ => Cut::Flush(1),
    };
    println!("qualification sequence={sequence} seed={seed} cut={cut:?}");
    let mut p = Pool::open(
        SimDisk::from_image(f.disk.image().to_vec()),
        Mode::ReadWrite,
    )
    .unwrap();
    let mut durable = f.model.clone();
    durable.patch(&mut p, &mut rng, true);
    let ack = p.commit(11).unwrap();
    let mut device = Device::new(p.into_disk());
    device.cut = Some(cut);
    let mut p = Pool::open(device, Mode::ReadWrite).unwrap();
    let mut next = durable.clone();
    for _ in 0..=rng.below(4) {
        next.patch(&mut p, &mut rng, true);
    }
    let error = if matches!(cut, Cut::Flush(_)) {
        DiskError::Io
    } else {
        DiskError::Gone
    };
    assert_eq!(p.commit(12), Err(Error::Disk(error)));
    let mut disk = crash(p, &mut rng);
    let mut p = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    let observed = p.last_commit();
    println!("qualification acknowledged={ack} observed={observed}");
    // Only a whole, issued slot can publish. Before any slot write, even
    // perfect survival of the volatile cache must leave the previous head.
    match cut {
        Cut::Write(0, _) | Cut::Write(1, 0) | Cut::Flush(1) => assert_eq!(observed, ack),
        Cut::LostReply => assert_eq!(observed, ack + 1),
        _ => assert!(observed == ack || observed == ack + 1),
    }
    if observed == ack + 1 {
        durable = next;
    }
    durable.verify(&mut p);
    drop(p);

    // Second cut inside recovery. Damage only the first copy retained by
    // "copy" and the snapshot. Interrupt its real rewrite at the flush.
    let at = f.copies[0] + rng.below(BLOCK as u64);
    println!("qualification op=repair offset={at} xor=1 cut=flush");
    disk.corrupt(at, &[1]);
    let mut device = Device::new(disk);
    device.cut = Some(Cut::Flush(1));
    let mut p = Pool::open(device, Mode::ReadWrite).unwrap();
    durable.read_clone(&mut p);
    assert_eq!(repair(&mut p), Err(Error::Disk(DiskError::Io)));
    let mut p = Pool::open(Device::new(crash(p, &mut rng)), Mode::ReadWrite).unwrap();
    assert_eq!(p.last_commit(), observed);
    durable.read_clone(&mut p);
    if p.repair_runnable() {
        assert_eq!(repair(&mut p), Ok(RepairProgress::Verified));
    }
    durable.verify(&mut p);
    durable.patch(&mut p, &mut rng, true);
    p.commit(13).unwrap();
    if sequence.is_multiple_of(4) {
        convert(&mut p, &durable);
    }
    // Purge expects matching ring copies. A lost reply after the final
    // flush leaves both copies intact, unlike a torn publication.
    if cut == Cut::LostReply {
        purge_scratch(&mut p, durable.volume);
    }
    let last = p.last_commit();
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(p.last_commit(), last);
    assert_eq!(p.lookup(durable.volume, ROOT_OBJ, b"scratch"), Ok(None));
    durable.verify(&mut p);
    let device = p.into_disk();
    println!(
        "qualification completed_sequence={sequence} final_blake3={}",
        blake3::hash(device.disk.borrow().image())
    );
}

pub(super) fn campaign(f: &mut Fixture, images: u64, sequences: u64) {
    let hash = blake3::hash(f.disk.image());
    println!("qualification fixture_blake3={hash}");
    loss_control(f);
    for image in 0..images {
        damage(f, image);
    }
    assert_eq!(blake3::hash(f.disk.image()), hash);
    println!("qualification checked_images={images} restored_blake3={hash}");
    for i in 0..sequences {
        sequence(f, i);
    }
    println!("qualification checked_sequences={sequences}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_durable_change_fails_while_both_images_are_clean() {
        loss_control(&mut Fixture::new());
    }

    #[test]
    fn last_damage_case_and_conversion_after_different_cuts() {
        let mut f = Fixture::new();
        damage(&mut f, IMAGES - 1);
        // First barrier, slot, final barrier and durable lost reply.
        for index in [4, 8, 16, 12] {
            sequence(&f, index);
        }
    }
}
