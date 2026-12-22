//! Destination admission and export sessions (KuraFS 6K-5, invariant K-E3): what may become
//! the export disk, the operator's consent to it, and the session that checks the disk's
//! identity again before every write phase. On host devices: `sumi-fat`'s in-memory disk
//! behind a bay a test can swap, replug or pull.

use super::*;
use export::{
    Access, AdmitRefusal, CONSENT_TTL_NS, Candidate, Consent, Context, EXPORT_NODE, Layout,
    OpenRefusal, SessionError, SessionState, Sessions, Stale, Stop,
};
use sumi_fat::{CheckReason, Device, DeviceError, Volume};
use sumi_kurafs::format::{FORMAT_VERSION, Label};
use sumi_kurafs::gpt::{KURA_POOL_TYPE, write_one};
use sumi_kurafs::sim::SimDisk;

const POOL: [u8; 16] = [0x51; 16];
const CTX: Context<'static> = Context {
    source_node: "/dev/blk0",
    source_pool: POOL,
};
const T0: u64 = 5_000_000_000_000;
const OWNER: u64 = 7;

/// One operation the bay passed on, for counting write phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Write,
    Flush,
}

struct BayInner {
    disk: MemDevice,
    /// Every call answers `Gone` (pulled out).
    gone: bool,
    flushes: usize,
    /// After this many flushes, the disk is replaced by the second field.
    swap_at: Option<(usize, MemDevice)>,
    /// After this many flushes, the disk is pulled and plugged in again at once: the next
    /// call answers `Gone`, and every call after it reaches the same disk again.
    pull_at: Option<usize>,
    blip: bool,
    /// Disks swapped out, in order.
    out: Vec<MemDevice>,
    log: Vec<Seen>,
    /// The medium generation the bay's driver reports (6K-1b); none unless a test sets one.
    generation: Option<u64>,
}

/// A drive bay: the device a session holds, whose disk a test can swap, pull and replug.
#[derive(Clone)]
struct Bay(Rc<RefCell<BayInner>>);

impl Bay {
    fn new(disk: MemDevice) -> Self {
        Bay(Rc::new(RefCell::new(BayInner {
            disk,
            gone: false,
            flushes: 0,
            swap_at: None,
            pull_at: None,
            blip: false,
            out: Vec::new(),
            log: Vec::new(),
            generation: None,
        })))
    }

    /// The driver's medium generation from now on (6K-1b).
    fn set_generation(&self, generation: Option<u64>) {
        self.0.borrow_mut().generation = generation;
    }

    /// Puts `disk` in the bay; answers the disk taken out.
    fn swap(&self, disk: MemDevice) -> MemDevice {
        std::mem::replace(&mut self.0.borrow_mut().disk, disk)
    }

    fn writes(&self) -> usize {
        self.0.borrow().disk.writes
    }

    fn data(&self) -> Vec<u8> {
        self.0.borrow().disk.data.clone()
    }

    fn set_gone(&self, gone: bool) {
        self.0.borrow_mut().gone = gone;
    }

    /// Runs of writes between flushes: the write phases the device saw.
    fn phases(&self) -> usize {
        let log = &self.0.borrow().log;
        let mut n = 0;
        let mut in_phase = false;
        for s in log {
            match s {
                Seen::Write if !in_phase => {
                    n += 1;
                    in_phase = true;
                }
                Seen::Write => {}
                Seen::Flush => in_phase = false,
            }
        }
        n
    }
}

impl Device for Bay {
    fn size(&self) -> u64 {
        self.0.borrow().disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        let mut b = self.0.borrow_mut();
        if b.gone || std::mem::take(&mut b.blip) {
            return Err(DeviceError::Gone);
        }
        b.disk.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        let mut b = self.0.borrow_mut();
        if b.gone || std::mem::take(&mut b.blip) {
            return Err(DeviceError::Gone);
        }
        b.log.push(Seen::Write);
        b.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        let mut b = self.0.borrow_mut();
        if b.gone || std::mem::take(&mut b.blip) {
            return Err(DeviceError::Gone);
        }
        b.log.push(Seen::Flush);
        let r = b.disk.flush();
        b.flushes += 1;
        let n = b.flushes;
        if b.swap_at.as_ref().is_some_and(|s| s.0 == n) {
            let (_, d) = b.swap_at.take().unwrap();
            let old = std::mem::replace(&mut b.disk, d);
            b.out.push(old);
        }
        if b.pull_at == Some(n) {
            b.blip = true;
        }
        r
    }
    fn generation(&self) -> Option<u64> {
        self.0.borrow().generation
    }
}

/// A device that must never be written (admission's read-only view).
struct NoWrite<D>(D);

impl<D: Device> Device for NoWrite<D> {
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn generation(&self) -> Option<u64> {
        self.0.generation()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        self.0.read(off, buf)
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DeviceError> {
        panic!("admission wrote to the device")
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        panic!("admission flushed the device")
    }
}

/// A device that must never be read (a node refused by name alone).
struct Untouched;

impl Device for Untouched {
    fn size(&self) -> u64 {
        64 << 20
    }
    fn read(&mut self, _: u64, _: &mut [u8]) -> Result<(), DeviceError> {
        panic!("read a device refused by its node")
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DeviceError> {
        panic!("wrote a device refused by its node")
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        panic!("flushed a device refused by its node")
    }
}

/// A fresh whole-disk volume with serial `id`.
fn disk(id: u32) -> MemDevice {
    let mut d = MemDevice::new(vec![0u8; fat::SMALL as usize]);
    let mut p = mkfs::Params::new(fat::SMALL, 1);
    p.volume_id = id;
    mkfs::format(&mut d, &p);
    d.writes = 0;
    d.flushes = 0;
    d
}

/// A disk with an MBR and one FAT32 partition (serial `id`) at LBA 2048.
fn mbr(id: u32) -> MemDevice {
    let total = 40usize << 20;
    let n = (fat::SMALL / 512) as u32;
    let mut img = vec![0u8; total];
    img[446 + 4] = 0x0C;
    img[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes());
    img[446 + 12..446 + 16].copy_from_slice(&n.to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;
    let vol = disk(id).data;
    img[2048 * 512..2048 * 512 + vol.len()].copy_from_slice(&vol);
    MemDevice::new(img)
}

/// A GPT disk with one basic data partition holding a FAT32 volume (serial `id`).
fn gpt(id: u32) -> MemDevice {
    let mut sd = SimDisk::new(64 << 20);
    let (start, len) = write_one(&mut sd, &BASIC, [1; 16], [2; 16]).unwrap();
    let mut img = sd.image().to_vec();
    let mut v = MemDevice::new(vec![0u8; len as usize]);
    let mut p = mkfs::Params::new(len, 1);
    p.volume_id = id;
    mkfs::format(&mut v, &p);
    img[start as usize..(start + len) as usize].copy_from_slice(&v.data);
    MemDevice::new(img)
}

/// A Kura pool label (sealed, as a pool writes it) with `uuid` at byte `at`.
fn label(img: &mut [u8], at: usize, uuid: [u8; 16]) {
    let l = Label {
        version: FORMAT_VERSION,
        pool_uuid: uuid,
        pool_blocks: 1 << 14,
        chunk_blocks: 256,
        created_ns: 1,
    };
    img[at..at + 4096].copy_from_slice(&l.encode());
}

/// An opener that hands over `dev` (the export disk opened with write rights).
fn now<D>(dev: D) -> impl FnOnce() -> Result<D, DeviceError> {
    move || Ok(dev)
}

/// An opener that must never be called: admission refused before write rights were taken.
fn never<D>() -> impl FnOnce() -> Result<D, DeviceError> {
    || panic!("opened the export disk with write rights before the consent passed")
}

fn inspect(dev: &mut MemDevice) -> Result<Candidate, AdmitRefusal> {
    let before = dev.writes;
    let r = export::inspect(EXPORT_NODE, NoWrite(&mut *dev), &CTX);
    assert_eq!(dev.writes, before);
    r
}

fn write_consent(c: &Candidate) -> Consent {
    Consent::confirmed(c.identity(), Access::Write, T0)
}

/// Inspects, consents to writing and admits the disk in `bay`.
fn session(bay: &Bay) -> export::Session<Bay> {
    let c = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).expect("inspect");
    let k = write_consent(&c);
    c.admit(k, now(bay.clone()), &CTX, OWNER, T0 + 1)
        .expect("admit")
}

fn run(dest: export::FatDestination<export::Guarded<Bay>>, files: &[(&str, Vec<u8>)]) -> Report {
    let (mut src, sels) = world(files);
    let j = job(sels);
    let mut d = dest;
    let p = export::prepare(&mut d, &j).expect("prepare");
    export::execute(&mut src, d, &j, p)
}

fn some_files() -> Vec<(&'static str, Vec<u8>)> {
    (0..9)
        .map(|i| {
            let name: &'static str = ["a", "b", "c", "d/e", "d/f", "g", "h", "i/j", "k"][i];
            (name, pattern(i as u64, 700 + 900 * i))
        })
        .collect()
}

#[test]
fn only_the_export_disk_is_admitted_and_a_refused_node_is_never_read() {
    assert_eq!(EXPORT_NODE, "/dev/blk1");
    assert_eq!(
        export::inspect("/dev/blk0", Untouched, &CTX),
        Err(AdmitRefusal::SourceDisk)
    );
    for node in ["/dev/blk2", "/dev/blk1/", "blk1", "", "/dev/blk"] {
        assert_eq!(
            export::inspect(node, Untouched, &CTX),
            Err(AdmitRefusal::NotExportDisk),
            "{node:?}"
        );
    }
    // A pool served from the export node itself: that node is the pool's.
    let odd = Context {
        source_node: EXPORT_NODE,
        source_pool: POOL,
    };
    assert_eq!(
        export::inspect(EXPORT_NODE, Untouched, &odd),
        Err(AdmitRefusal::SourceDisk)
    );
    assert!(AdmitRefusal::SourceDisk.message().contains("never writes"));
}

#[test]
fn the_pools_own_disk_is_refused_by_its_label_on_any_node() {
    // A raw pool: the label at block 0, or at the last block.
    for end in [false, true] {
        let mut dev = disk(1);
        let at = if end { dev.data.len() - 4096 } else { 0 };
        label(&mut dev.data, at, POOL);
        assert_eq!(
            inspect(&mut dev),
            Err(AdmitRefusal::SourceDisk),
            "end {end}"
        );
    }
    // A GPT disk whose Kura partition holds the source pool (the system disk attached twice).
    let mut sd = SimDisk::new(64 << 20);
    let (start, _) = write_one(&mut sd, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let mut dev = MemDevice::new(sd.image().to_vec());
    label(&mut dev.data, start as usize, POOL);
    assert_eq!(inspect(&mut dev), Err(AdmitRefusal::SourceDisk));
    // The same, its label found only at the partition's last block (the backup copy).
    let (start, len) = write_one(&mut sd, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let mut dev = MemDevice::new(sd.image().to_vec());
    label(&mut dev.data, (start + len) as usize - 4096, POOL);
    assert_eq!(inspect(&mut dev), Err(AdmitRefusal::SourceDisk));
    // Magic and UUID without a valid seal are no label: another pool, not this one.
    let mut dev = disk(1);
    label(&mut dev.data, 0, POOL);
    dev.data[100] ^= 1;
    assert_eq!(
        inspect(&mut dev),
        Err(AdmitRefusal::Volume(OpenRefusal::KuraPool))
    );
}

#[test]
fn installation_media_and_other_pools_are_refused() {
    // Installation media (Q15): a Kura pool on blk1, another pool's UUID.
    let mut sd = SimDisk::new(64 << 20);
    let (start, _) = write_one(&mut sd, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let mut dev = MemDevice::new(sd.image().to_vec());
    label(&mut dev.data, start as usize, [0x77; 16]);
    let e = inspect(&mut dev).unwrap_err();
    assert_eq!(e, AdmitRefusal::Volume(OpenRefusal::KuraPool));
    assert!(e.message().contains("installation media"));
    // A GPT Kura partition with no label yet, and a raw pool of another UUID.
    let mut dev = MemDevice::new(sd.image().to_vec());
    assert_eq!(
        inspect(&mut dev),
        Err(AdmitRefusal::Volume(OpenRefusal::KuraPool))
    );
    let mut dev = disk(1);
    label(&mut dev.data, 0, [0x77; 16]);
    assert_eq!(
        inspect(&mut dev),
        Err(AdmitRefusal::Volume(OpenRefusal::KuraPool))
    );
}

#[test]
fn ambiguous_unusable_and_untrusted_volumes_are_refused() {
    // Two FAT32 partitions.
    let mut dev = mbr(1);
    dev.data[462 + 4] = 0x0B;
    dev.data[462 + 8..462 + 12].copy_from_slice(&80_000u32.to_le_bytes());
    dev.data[462 + 12..462 + 16].copy_from_slice(&1000u32.to_le_bytes());
    assert_eq!(
        inspect(&mut dev),
        Err(AdmitRefusal::Volume(OpenRefusal::Ambiguous))
    );
    // Nothing on it: never formatted.
    let mut dev = MemDevice::new(vec![0u8; 8 << 20]);
    assert_eq!(
        inspect(&mut dev),
        Err(AdmitRefusal::Volume(OpenRefusal::NotFat32))
    );
    // FAT mirroring turned off.
    let mut dev = disk(1);
    dev.data[40] |= 0x80;
    assert_eq!(
        inspect(&mut dev),
        Err(AdmitRefusal::Volume(OpenRefusal::BadVolume))
    );
    // FAT copies that disagree (owner ruling 2026-12-19), clean or dirty: never admitted,
    // not even to check.
    let p = mkfs::Params::new(fat::SMALL, 1);
    let l = mkfs::layout(&p);
    for dirty in [false, true] {
        let mut dev = disk(1);
        let at = (u64::from(p.reserved) + u64::from(l.fat_sectors)) as usize * 512 + 400;
        dev.data[at..at + 4].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        if dirty {
            let fat0 = usize::from(p.reserved) * 512 + 4;
            dev.data[fat0 + 3] &= !0x08;
        }
        let e = inspect(&mut dev).unwrap_err();
        assert_eq!(
            e,
            AdmitRefusal::Volume(OpenRefusal::ReExport(CheckReason::FatMismatch))
        );
        assert!(e.message().contains("export again"));
    }
    // A device that fails while it is looked at.
    let mut dev = disk(1);
    dev.faults.gone.set(true);
    assert_eq!(
        inspect(&mut dev),
        Err(AdmitRefusal::Volume(OpenRefusal::Device(DeviceError::Gone)))
    );
}

/// Leaves `dev` dirty: changed and flushed, never closed.
fn make_dirty(dev: &mut MemDevice) {
    let mut vol = Volume::open(&mut *dev).unwrap();
    let root = vol.root();
    fat::put(&mut vol, root, "x", b"y", 10);
    vol.flush().unwrap();
    let _ = vol.into_device();
}

#[test]
fn a_dirty_volume_is_admitted_for_checking_only() {
    let mut dev = disk(1);
    make_dirty(&mut dev);
    let c = inspect(&mut dev).unwrap();
    assert_eq!(c.access(), Access::Check);
    assert_eq!(c.check_only(), Some(CheckReason::Dirty));
    // Writing is refused, whatever the operator confirms.
    let w = write_consent(&c);
    assert_eq!(
        c.clone()
            .admit(w, never::<Bay>(), &CTX, OWNER, T0 + 1)
            .err(),
        Some(AdmitRefusal::CheckOnly(CheckReason::Dirty))
    );
    // Checking is admitted: the destination is read-only and a run writes nothing.
    let writes = dev.writes;
    let k = Consent::confirmed(c.identity(), Access::Check, T0);
    let bay = Bay::new(dev.clone());
    let bay_writes = bay.writes();
    let mut s = c.admit(k, now(bay.clone()), &CTX, OWNER, T0 + 1).unwrap();
    assert_eq!(s.access(), Access::Check);
    let mut d = s.open(Rule::UTC, T0 + 2).unwrap();
    assert!(d.read_only());
    let (mut src, files) = world(&[("a", pattern(1, 100))]);
    let p = export::prepare_verified(&mut d, &job(files), &mut src).unwrap();
    assert_eq!(p.plan.len(), 1);
    assert_eq!(p.record_generation(), None);
    let r = run(d, &[("a", pattern(1, 100))]);
    assert_eq!(r.stopped, Some(Stop::ReadOnly));
    assert_eq!(bay.writes(), bay_writes);
    assert_eq!(dev.writes, writes);
    assert_eq!(s.state(), SessionState::Done);
}

#[test]
fn recovery_checks_an_earlier_copy_on_dirty_fat_without_writing() {
    let (mut src, files) = world(&[("a", pattern(1, 200))]);
    let j = job(files);
    let mut dev = disk(1);
    assert!(export(&mut dev, &mut src, &j).complete());
    make_dirty(&mut dev);
    let c = inspect(&mut dev).unwrap();
    assert_eq!(c.access(), Access::Check);
    let consent = Consent::confirmed(c.identity(), Access::Check, T0);
    let mut s = c
        .admit(consent, now(NoWrite(dev)), &CTX, OWNER, T0 + 1)
        .unwrap();
    let mut d = s.open(Rule::UTC, T0 + 2).unwrap();
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(p.record_generation().is_some());
    assert_eq!(p.kept[0].outcome, export::Outcome::AlreadyExported);
    src.files.get_mut(&10).unwrap().data[0] ^= 1;
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert_eq!(p.lost.len(), 1);
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.stopped, Some(Stop::ReadOnly));
}

#[test]
fn a_check_consent_never_writes_a_writable_disk() {
    let bay = Bay::new(disk(1));
    let c = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
    assert_eq!(c.access(), Access::Write);
    let k = Consent::confirmed(c.identity(), Access::Check, T0);
    let mut s = c.admit(k, now(bay.clone()), &CTX, OWNER, T0 + 1).unwrap();
    let d = s.open(Rule::UTC, T0 + 2).unwrap();
    assert!(d.read_only());
    let r = run(d, &[("a", pattern(1, 100))]);
    assert_eq!(r.stopped, Some(Stop::ReadOnly));
    assert_eq!(bay.writes(), 0);
}

#[test]
fn nothing_is_written_before_the_run() {
    let bay = Bay::new(disk(1));
    let before = bay.data();
    let mut s = session(&bay);
    assert_eq!(s.state(), SessionState::Admitted);
    let mut d = s.open(Rule::UTC, T0 + 2).unwrap();
    assert_eq!(s.state(), SessionState::Open);
    let (_, sels) = world(&some_files());
    let p = export::prepare(&mut d, &job(sels)).unwrap();
    assert!(!p.plan.is_empty());
    drop(d);
    assert_eq!(bay.writes(), 0);
    assert_eq!(bay.0.borrow().disk.flushes, 0);
    assert_eq!(bay.data(), before);
    assert_eq!(s.checks(), 0, "no write, so no write phase to check");
    assert_eq!(s.state(), SessionState::Done);
}

#[test]
fn the_identity_names_the_disk() {
    let mut a = disk(0x7C42_A891);
    let c = inspect(&mut a).unwrap();
    let id = c.identity();
    assert_eq!(id.alias(), "7C42-A891");
    assert_eq!(id.label_text(), "SUMI EXPORT");
    assert_eq!(id.layout, Layout::Whole);
    assert_eq!((id.offset, id.len), (0, fat::SMALL));
    assert_eq!(id.node, EXPORT_NODE);
    assert_eq!(
        id.describe(),
        "FAT32 volume \"SUMI EXPORT\", serial 7C42-A891, 36.0 MiB on /dev/blk1 (the whole disk)."
    );
    // The same disk again is the same identity; another serial is another disk.
    assert_eq!(inspect(&mut disk(0x7C42_A891)).unwrap(), c);
    assert_ne!(
        inspect(&mut disk(0x7C42_A892)).unwrap().identity().digest,
        id.digest
    );
    // Partitioned disks: their layout and the volume's place.
    let m = inspect(&mut mbr(5)).unwrap();
    assert_eq!(m.identity().layout, Layout::Mbr);
    assert_eq!(m.identity().offset, 2048 * 512);
    assert!(m.identity().describe().contains("an MBR partition"));
    let g = inspect(&mut gpt(5)).unwrap();
    assert_eq!(g.identity().layout, Layout::Gpt);
    assert!(g.identity().describe().contains("a GPT partition"));
    // A label of spaces, or `NO NAME`, is unnamed.
    let mut n = disk(3);
    n.data[71..82].copy_from_slice(b"NO NAME    ");
    assert!(
        inspect(&mut n)
            .unwrap()
            .identity()
            .describe()
            .contains("volume unnamed")
    );
}

#[test]
fn an_export_leaves_the_identity_as_it_found_it() {
    for (name, img) in [("whole", disk(9)), ("mbr", mbr(9)), ("gpt", gpt(9))] {
        let bay = Bay::new(img);
        let shown = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
        let mut s = session(&bay);
        let d = s.open(Rule::UTC, T0 + 2).unwrap();
        let r = run(d, &some_files());
        assert!(r.complete(), "{name}: {r:#?}");
        assert_eq!(s.state(), SessionState::Done, "{name}");
        // Every write phase was checked, and none found a change.
        assert!(bay.phases() >= 3, "{name}");
        assert_eq!(s.checks() as usize, bay.phases(), "{name}");
        let after = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
        assert_eq!(after, shown, "{name}");
    }
}

#[test]
fn a_consent_for_another_disk_admits_nothing() {
    let mut a = disk(1);
    let mut b = disk(2);
    let ca = inspect(&mut a).unwrap();
    let cb = inspect(&mut b).unwrap();
    let ka = write_consent(&ca);
    assert_eq!(
        cb.admit(ka, never::<Bay>(), &CTX, OWNER, T0 + 1).err(),
        Some(AdmitRefusal::WrongIdentity)
    );
    assert_eq!(b.writes, 0);
}

#[test]
fn a_disk_swapped_after_it_was_shown_is_refused() {
    let mut a = disk(1);
    let c = inspect(&mut a).unwrap();
    let k = write_consent(&c);
    // Another FAT disk in the bay when write rights are taken.
    let mut b = disk(2);
    assert_eq!(
        c.clone().admit(k, now(&mut b), &CTX, OWNER, T0 + 1).err(),
        Some(AdmitRefusal::Changed)
    );
    // The same disk, its partition table changed (the volume moved): changed too.
    let mut m = mbr(1);
    let cm = inspect(&mut m).unwrap();
    let km = write_consent(&cm);
    let mut moved = MemDevice::new(m.data.clone());
    moved.data[446 + 12..446 + 16].copy_from_slice(&((fat::SMALL / 512) as u32 + 8).to_le_bytes());
    assert_eq!(
        cm.admit(km, now(&mut moved), &CTX, OWNER, T0 + 1).err(),
        Some(AdmitRefusal::Changed)
    );
    // Installation media in the bay: refused as what it is now.
    let mut sd = SimDisk::new(64 << 20);
    write_one(&mut sd, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    let mut media = MemDevice::new(sd.image().to_vec());
    assert_eq!(
        {
            let k = write_consent(&c);
            c.admit(k, now(&mut media), &CTX, OWNER, T0 + 1).err()
        },
        Some(AdmitRefusal::Volume(OpenRefusal::KuraPool))
    );
    assert_eq!(
        (a.writes, b.writes, moved.writes, media.writes),
        (0, 0, 0, 0)
    );
}

#[test]
fn an_old_consent_admits_nothing() {
    let mut a = disk(1);
    let c = inspect(&mut a).unwrap();
    let k = write_consent(&c);
    assert_eq!(k.expires_ns(), T0 + CONSENT_TTL_NS);
    assert_eq!(
        c.clone()
            .admit(k, never::<Bay>(), &CTX, OWNER, T0 + CONSENT_TTL_NS)
            .err(),
        Some(AdmitRefusal::Expired)
    );
    // A consent from the future (another clock) admits nothing either.
    assert_eq!(
        c.clone()
            .admit(write_consent(&c), never::<Bay>(), &CTX, OWNER, T0 - 1)
            .err(),
        Some(AdmitRefusal::Expired)
    );
    // Admitted in time, opened too late: the session expires and releases the disk.
    let mut s = c
        .clone()
        .admit(
            write_consent(&c),
            now(&mut a),
            &CTX,
            OWNER,
            T0 + CONSENT_TTL_NS - 1,
        )
        .unwrap();
    assert_eq!(
        s.open(Rule::UTC, T0 + CONSENT_TTL_NS).err(),
        Some(SessionError::Expired)
    );
    assert_eq!(s.state(), SessionState::Expired);
    assert!(!s.holds_disk());
    assert_eq!(s.open(Rule::UTC, T0 + 1).err(), Some(SessionError::Expired));
    drop(s);
    assert_eq!(a.writes, 0);
}

#[test]
fn a_session_gives_one_destination() {
    let bay = Bay::new(disk(1));
    let mut s = session(&bay);
    let d = s.open(Rule::UTC, T0 + 2).unwrap();
    assert_eq!(
        s.open(Rule::UTC, T0 + 3).err(),
        Some(SessionError::NotAdmitted)
    );
    let r = run(d, &[("a", pattern(1, 3000))]);
    assert!(r.complete());
    assert_eq!(s.state(), SessionState::Done);
    assert_eq!(
        s.open(Rule::UTC, T0 + 3).err(),
        Some(SessionError::NotAdmitted)
    );
    let o = oracle(&bay.0.borrow().disk);
    o.assert_clean();
    assert_eq!(o.file("/Recovered/a"), Some(pattern(1, 3000)));
}

#[test]
fn a_disk_swapped_before_the_destination_opens_is_stale() {
    let bay = Bay::new(disk(1));
    let mut s = session(&bay);
    bay.swap(disk(2));
    assert_eq!(
        s.open(Rule::UTC, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Changed))
    );
    assert_eq!(s.state(), SessionState::Stale(Stale::Changed));
    assert_eq!(bay.writes(), 0);
    // A disk that became dirty since admission (someone else wrote it) is not this disk
    // to a writing session.
    let bay = Bay::new(disk(1));
    let mut s = session(&bay);
    let mut d = bay.swap(disk(0));
    make_dirty(&mut d);
    bay.swap(d);
    let w = bay.writes();
    assert_eq!(
        s.open(Rule::UTC, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Changed))
    );
    assert_eq!(bay.writes(), w);
    // A disk pulled before the destination opens.
    let bay = Bay::new(disk(1));
    let mut s = session(&bay);
    bay.set_gone(true);
    assert_eq!(
        s.open(Rule::UTC, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Lost))
    );
}

#[test]
fn guarded_fat_rechecks_a_closed_resume_before_accepting_it() {
    let mut dev = disk(1);
    let (mut src, files) = world(&[("a", vec![1])]);
    let j = job(files);
    assert!(export(&mut dev, &mut src, &j).complete());
    let bay = Bay::new(dev);
    let mut s = session(&bay);
    let mut d = s.open(Rule::UTC, T0 + 2).unwrap();
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert_eq!(p.kept.len(), 1);
    assert!(p.plan.is_empty());
    bay.swap(disk(2));
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(r.recovered(), 0);
    assert_eq!(
        r.stopped,
        Some(Stop::DestinationLost(export::DestFault::Lost))
    );
    assert_eq!(s.state(), SessionState::Stale(Stale::Changed));
    assert_eq!(bay.writes(), 0);
}

#[test]
fn a_disk_swapped_between_plan_and_run_is_never_written() {
    for (name, a, b) in [
        ("whole", disk(1), disk(2)),
        ("mbr", mbr(1), mbr(2)),
        ("gpt", gpt(1), gpt(2)),
    ] {
        let bay = Bay::new(a);
        let mut s = session(&bay);
        let mut d = s.open(Rule::UTC, T0 + 2).unwrap();
        let (mut src, sels) = world(&some_files());
        let j = job(sels);
        let p = export::prepare(&mut d, &j).unwrap();
        let a = bay.swap(b.clone());
        let r = export::execute(&mut src, d, &j, p);
        assert_eq!(
            r.stopped,
            Some(Stop::DestinationLost(export::DestFault::Lost)),
            "{name}"
        );
        assert_eq!(r.recovered(), 0, "{name}");
        assert_eq!(bay.writes(), 0, "{name}: the swapped-in disk was written");
        assert_eq!(bay.data(), b.data, "{name}");
        assert_eq!(a.writes, 0, "{name}");
        assert_eq!(s.state(), SessionState::Stale(Stale::Changed), "{name}");
        assert_eq!(s.checks(), 1, "{name}");
    }
}

#[test]
fn a_disk_swapped_during_a_run_takes_no_write_after_the_flush() {
    // How many flushes an undisturbed run makes.
    let bay = Bay::new(disk(1));
    let mut s = session(&bay);
    let d = s.open(Rule::UTC, T0 + 2).unwrap();
    assert!(run(d, &some_files()).complete());
    let flushes = bay.0.borrow().flushes;
    assert!(flushes > 4);
    for at in 1..flushes {
        let bay = Bay::new(disk(1));
        let b = disk(2);
        bay.0.borrow_mut().swap_at = Some((at, b.clone()));
        let mut s = session(&bay);
        let d = s.open(Rule::UTC, T0 + 2).unwrap();
        let r = run(d, &some_files());
        let swapped = !bay.0.borrow().out.is_empty();
        assert!(swapped, "at {at}");
        // Every write after the swap was refused before it reached the new disk.
        assert_eq!(bay.writes(), 0, "at {at}");
        assert_eq!(bay.data(), b.data, "at {at}");
        // Lost mid-run, or at the close's last write (the clean mark) after its flush.
        assert!(
            matches!(
                r.stopped,
                Some(
                    Stop::DestinationLost(export::DestFault::Lost)
                        | Stop::CloseFailed(export::DestFault::Lost)
                )
            ),
            "at {at}: {r:#?}"
        );
        assert_eq!(s.state(), SessionState::Stale(Stale::Changed), "at {at}");
        // What was published before the swap stays on the first disk, readable.
        let first = bay.0.borrow().out[0].clone();
        let o = oracle(&first);
        o.assert_repairable();
        for f in r.files.iter().filter(|f| f.outcome.recovered()) {
            let path = format!("/Recovered/{}/{}", f.dir.join("/"), f.name).replace("//", "/");
            assert!(o.file(&path).is_some(), "at {at}: {path}");
        }
    }
}

#[test]
fn a_replugged_disk_stays_stale() {
    let bay = Bay::new(disk(1));
    bay.0.borrow_mut().pull_at = Some(2);
    let mut s = session(&bay);
    let d = s.open(Rule::UTC, T0 + 2).unwrap();
    let r = run(d, &some_files());
    assert!(
        matches!(r.stopped, Some(Stop::DestinationLost(_))),
        "{r:#?}"
    );
    assert_eq!(s.state(), SessionState::Stale(Stale::Lost));
    // The same disk answered again at once, and nothing more reached it.
    let log = &bay.0.borrow().log;
    let second = log
        .iter()
        .enumerate()
        .filter(|(_, s)| **s == Seen::Flush)
        .nth(1)
        .map(|(i, _)| i)
        .unwrap();
    assert_eq!(
        log.len(),
        second + 1,
        "nothing reached the disk after the replug"
    );
}

#[test]
fn one_session_holds_the_export_disk() {
    let mut all: Sessions<Bay> = Sessions::default();
    let a = Bay::new(disk(1));
    let c = export::inspect(EXPORT_NODE, NoWrite(a.clone()), &CTX).unwrap();
    all.admit(
        c.clone(),
        write_consent(&c),
        now(a.clone()),
        &CTX,
        OWNER,
        T0 + 1,
    )
    .unwrap();
    assert!(all.busy());
    // A second admission while it is live, by anyone, and before write rights are taken.
    assert_eq!(
        all.admit(
            c.clone(),
            write_consent(&c),
            never(),
            &CTX,
            OWNER + 1,
            T0 + 2
        )
        .err(),
        Some(AdmitRefusal::Busy)
    );
    // Only its owner reaches it.
    assert!(all.get(OWNER + 1).is_none());
    assert!(!all.end(OWNER + 1));
    assert!(all.get(OWNER).is_some());
    // Its owner's connection closes: an admitted session ends and frees the disk.
    all.connection_closed(OWNER);
    assert!(!all.busy());
    // An open session ended by its owner holds the disk until its destination goes.
    all.admit(
        c.clone(),
        write_consent(&c),
        now(a.clone()),
        &CTX,
        OWNER,
        T0 + 3,
    )
    .unwrap();
    // 6K-1b: an admitted session has a deadline, its consent's end; an open one has none.
    let end = T0 + CONSENT_TTL_NS;
    assert_eq!(all.deadline(), Some(end));
    let d = all.get(OWNER).unwrap().open(Rule::UTC, T0 + 4).unwrap();
    assert_eq!(all.deadline(), None);
    assert!(all.end(OWNER));
    assert!(all.get(OWNER).is_none());
    assert!(all.busy());
    assert_eq!(
        all.admit(c.clone(), write_consent(&c), never(), &CTX, OWNER, T0 + 5)
            .err(),
        Some(AdmitRefusal::Busy)
    );
    drop(d);
    assert!(!all.busy());
    all.admit(
        c.clone(),
        write_consent(&c),
        now(a.clone()),
        &CTX,
        OWNER,
        T0 + 6,
    )
    .unwrap();
    // An admitted session not opened in time expires and frees the disk.
    all.expire(T0 + CONSENT_TTL_NS);
    assert!(!all.busy());
    assert!(all.get(OWNER).is_none());
    assert_eq!(a.writes(), 0);
}

#[test]
fn a_stale_session_holds_the_export_disk_until_its_device_drops() {
    let mut all: Sessions<Bay> = Sessions::default();
    let a = Bay::new(disk(1));
    let c = export::inspect(EXPORT_NODE, NoWrite(a.clone()), &CTX).unwrap();
    let s = all
        .admit(
            c.clone(),
            write_consent(&c),
            now(a.clone()),
            &CTX,
            OWNER,
            T0 + 1,
        )
        .unwrap();
    let mut g = s.open_device(T0 + 2).unwrap();
    // The disk is pulled while a run holds the device: the session is stale, but the
    // device (the driver's one writer) is still held.
    a.set_gone(true);
    let mut b = [0u8; 512];
    assert_eq!(g.read(0, &mut b), Err(DeviceError::Gone));
    a.set_gone(false);
    assert!(all.get(OWNER).is_none());
    assert!(all.busy());
    all.expire(T0 + 3);
    all.expire(T0 + CONSENT_TTL_NS + 1);
    assert!(all.busy());
    assert_eq!(
        all.admit(c.clone(), write_consent(&c), never(), &CTX, OWNER, T0 + 4)
            .err(),
        Some(AdmitRefusal::Busy)
    );
    // Its owner leaving does not free it either.
    all.connection_closed(OWNER);
    assert!(all.busy());
    // Once the device drops, the disk is free, and the session still says why it ended.
    drop(g);
    assert!(!all.busy());
    let s = all
        .admit(
            c.clone(),
            write_consent(&c),
            now(a.clone()),
            &CTX,
            OWNER,
            T0 + 5,
        )
        .unwrap();
    assert_eq!(s.state(), SessionState::Admitted);
    assert_eq!(a.writes(), 0);
}

#[test]
fn the_write_device_is_opened_only_after_the_consent_passes() {
    let a = Bay::new(disk(1));
    let c = export::inspect(EXPORT_NODE, NoWrite(a.clone()), &CTX).unwrap();
    // A wrong, old or check-only consent never calls the opener (`never` panics); each
    // refusal is above, in the tests of each. Here: a failing opener refuses as the device
    // does, and a good one is called once.
    assert_eq!(
        c.clone()
            .admit(
                write_consent(&c),
                || Err::<Bay, _>(DeviceError::Gone),
                &CTX,
                OWNER,
                T0 + 1
            )
            .err(),
        Some(AdmitRefusal::Volume(OpenRefusal::Device(DeviceError::Gone)))
    );
    let mut opened = 0;
    let k = write_consent(&c);
    let s = c
        .admit(
            k,
            || {
                opened += 1;
                Ok(a.clone())
            },
            &CTX,
            OWNER,
            T0 + 1,
        )
        .unwrap();
    assert_eq!(s.state(), SessionState::Admitted);
    assert_eq!(opened, 1);
}

/// A device whose reads in `[from, to)` fail with `Io` once `on` is set.
#[derive(Clone)]
struct Flaky(Rc<RefCell<(MemDevice, bool, u64, u64)>>);

impl Flaky {
    fn new(d: MemDevice, from: u64, to: u64) -> Self {
        Flaky(Rc::new(RefCell::new((d, false, from, to))))
    }
    fn fail(&self) {
        self.0.borrow_mut().1 = true;
    }
    fn writes(&self) -> usize {
        self.0.borrow().0.writes
    }
}

impl Device for Flaky {
    fn size(&self) -> u64 {
        self.0.borrow().0.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        let mut b = self.0.borrow_mut();
        if b.1 && off < b.3 && off + buf.len() as u64 > b.2 {
            return Err(DeviceError::Io);
        }
        b.0.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        self.0.borrow_mut().0.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        self.0.borrow_mut().0.flush()
    }
}

fn flaky_session(f: &Flaky) -> export::Session<Flaky> {
    let c = export::inspect(EXPORT_NODE, NoWrite(f.clone()), &CTX).unwrap();
    let k = write_consent(&c);
    c.admit(k, now(f.clone()), &CTX, OWNER, T0 + 1).unwrap()
}

#[test]
fn an_identity_that_cannot_be_read_again_is_unconfirmed() {
    // During a run: the first write phase's check cannot read sector 0.
    let f = Flaky::new(disk(1), 0, 512);
    let mut s = flaky_session(&f);
    let mut d = s.open(Rule::UTC, T0 + 2).unwrap();
    let (mut src, sels) = world(&some_files());
    let j = job(sels);
    let p = export::prepare(&mut d, &j).unwrap();
    f.fail();
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(f.writes(), 0);
    assert_eq!(s.state(), SessionState::Stale(Stale::Unconfirmed));
    assert_eq!(s.checks(), 1);
    assert_eq!(
        r.stopped,
        Some(Stop::DestinationLost(export::DestFault::Lost)),
        "{r:#?}"
    );
    // At the open.
    let f = Flaky::new(disk(1), 0, 512);
    let mut s = flaky_session(&f);
    f.fail();
    assert_eq!(
        s.open(Rule::UTC, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Unconfirmed))
    );
    assert_eq!(s.state(), SessionState::Stale(Stale::Unconfirmed));
    assert!(!s.holds_disk());
    assert_eq!(f.writes(), 0);
}

#[test]
fn a_volume_that_no_longer_opens_at_the_open_is_stale() {
    // An `Io` past the identity sectors (the FAT) while the volume opens: unconfirmed.
    let p = mkfs::Params::new(fat::SMALL, 1);
    let fat0 = u64::from(p.reserved) * 512;
    let f = Flaky::new(disk(1), fat0, fat0 + 512);
    let mut s = flaky_session(&f);
    f.fail();
    assert_eq!(
        s.open(Rule::UTC, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Unconfirmed))
    );
    assert_eq!(f.writes(), 0);
    // FAT copies that came to disagree after admission, the identity sectors untouched:
    // refused by the volume, and stale (changed), for writing and for checking alike.
    let l = mkfs::layout(&p);
    for access in [Access::Write, Access::Check] {
        let bay = Bay::new(disk(1));
        let c = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
        let k = Consent::confirmed(c.identity(), access, T0);
        let mut s = c.admit(k, now(bay.clone()), &CTX, OWNER, T0 + 1).unwrap();
        let mut d = bay.swap(disk(0));
        let at = (u64::from(p.reserved) + u64::from(l.fat_sectors)) as usize * 512 + 400;
        d.data[at..at + 4].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
        bay.swap(d);
        let w = bay.writes();
        assert_eq!(
            s.open(Rule::UTC, T0 + 2).err(),
            Some(SessionError::Stale(Stale::Changed)),
            "{access:?}"
        );
        assert_eq!(s.state(), SessionState::Stale(Stale::Changed));
        assert_eq!(bay.writes(), w);
    }
    // A Kura pool label written over the disk's last block: refused by the volume's probe.
    let bay = Bay::new(disk(1));
    let mut s = session(&bay);
    let mut d = bay.swap(disk(0));
    let end = d.data.len() - 4096;
    label(&mut d.data, end, [0x77; 16]);
    bay.swap(d);
    assert_eq!(
        s.open(Rule::UTC, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Changed))
    );
}

#[test]
fn a_check_session_hands_out_a_device_that_never_writes() {
    let bay = Bay::new(disk(1));
    let c = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
    let k = Consent::confirmed(c.identity(), Access::Check, T0);
    let mut s = c.admit(k, now(bay.clone()), &CTX, OWNER, T0 + 1).unwrap();
    let mut g = s.open_device(T0 + 2).unwrap();
    assert_eq!(s.state(), SessionState::Open);
    let mut b = [0u8; 512];
    g.read(0, &mut b).unwrap();
    assert_eq!(g.write(4096, &b), Err(DeviceError::Io));
    assert_eq!(g.flush(), Err(DeviceError::Io));
    assert_eq!(s.checks(), 0, "a refused write is no write phase");
    drop(g);
    assert_eq!(bay.writes(), 0);
    assert_eq!(bay.0.borrow().log, Vec::new());
    assert_eq!(s.state(), SessionState::Done);
    // A write session's device does write.
    let bay = Bay::new(disk(1));
    let mut s = session(&bay);
    let mut g = s.open_device(T0 + 2).unwrap();
    g.read(4096, &mut b).unwrap();
    g.write(4096, &b).unwrap();
    assert_eq!(s.checks(), 1);
    assert_eq!(bay.writes(), 1);
}

#[test]
fn a_disk_made_dirty_after_it_was_shown_is_changed() {
    let mut a = disk(1);
    let c = inspect(&mut a).unwrap();
    assert_eq!(c.access(), Access::Write);
    let k = write_consent(&c);
    make_dirty(&mut a);
    let w = a.writes;
    assert_eq!(
        c.admit(k, now(&mut a), &CTX, OWNER, T0 + 1).err(),
        Some(AdmitRefusal::Changed)
    );
    assert_eq!(a.writes, w);
}

#[test]
fn a_gpt_found_by_its_backup_header_alone_is_a_gpt() {
    let mut img = gpt(6);
    img.data[512..1024].fill(0);
    let bay = Bay::new(img);
    let shown = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
    assert_eq!(shown.identity().layout, Layout::Gpt);
    let mut s = session(&bay);
    let d = s.open(Rule::UTC, T0 + 2).unwrap();
    let r = run(d, &some_files());
    assert!(r.complete(), "{r:#?}");
    assert_eq!(s.state(), SessionState::Done);
    let after = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
    assert_eq!(after, shown);
}

/// The same disk pulled, changed elsewhere and plugged in again between inspection and
/// admission, its identity sectors unchanged, with the driver's medium generation (6K-1b):
/// the generation its driver reports moves on, so it is `Changed`.
fn replug_between_inspection_and_admission(before: u64, after: u64) -> Result<(), AdmitRefusal> {
    let bay = Bay::new(disk(1));
    bay.set_generation(Some(before));
    let c = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
    let mut d = bay.swap(disk(0));
    {
        let mut vol = Volume::open(&mut d).unwrap();
        let root = vol.root();
        fat::put(&mut vol, root, "elsewhere", b"changed", 10);
        vol.close().unwrap();
    }
    bay.swap(d);
    bay.set_generation(Some(after));
    let k = write_consent(&c);
    c.admit(k, now(bay.clone()), &CTX, OWNER, T0 + 1)
        .map(|_| ())
}

/// 6K-1b closes the gap 6K-5 left (K-E3): a medium change the driver saw between inspection
/// and admission (a resize, a driver restart) is `Changed`, and nothing is opened for writing
/// past that refusal.
#[test]
fn a_replug_between_inspection_and_admission_is_changed() {
    assert_eq!(
        replug_between_inspection_and_admission(1_000, 1_001),
        Err(AdmitRefusal::Changed)
    );
}

/// The gap that stays (K-E3): a swap the driver never sees (QEMU swapping the backing file
/// at the same size, a byte-identical copy) leaves the generation as it was, so the same disk
/// changed elsewhere, its identity sectors unchanged, is admitted. This pins it.
#[test]
fn gap_a_swap_the_driver_does_not_see_is_not_seen() {
    assert_eq!(
        replug_between_inspection_and_admission(1_000, 1_000),
        Ok(())
    );
}

/// 6K-1b: the generation is part of the identity: the same disk under two generations, or
/// with none and with one, has two digests; under one generation, one. A session's guarded
/// device reports its disk's generation.
#[test]
fn the_generation_is_part_of_the_identity() {
    let bay = Bay::new(disk(1));
    let digest = |bay: &Bay| {
        export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX)
            .unwrap()
            .identity()
            .digest
    };
    let none = digest(&bay);
    bay.set_generation(Some(0));
    let zero = digest(&bay);
    bay.set_generation(Some(7));
    let seven = digest(&bay);
    assert_ne!(none, zero);
    assert_ne!(zero, seven);
    assert_eq!(seven, digest(&bay));
    let mut s = session(&bay);
    let d = s.open_device(T0 + 2).unwrap();
    assert_eq!(d.generation(), Some(7));
}

#[test]
fn recovery_worker_can_own_guarded_destinations() {
    fn check_send<T: Send>() {}
    check_send::<export::FatDestination<export::Guarded<Untouched>>>();
    check_send::<export::KuraDestination<export::Guarded<Untouched>>>();
}

#[test]
fn recovery_resume_identity_binds_the_selection_and_disk_across_reboots() {
    let bay = Bay::new(disk(1));
    let identity = || {
        export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX)
            .unwrap()
            .identity()
            .clone()
    };
    let first = identity();
    bay.set_generation(Some(7));
    let second = identity();
    assert_eq!(first.generation, None);
    assert_eq!(second.generation, Some(7));
    assert_ne!(first.digest, second.digest);
    assert_eq!(first.stable, second.stable);

    let dir = FileRef {
        vol: VolId(1),
        obj: ObjId(2),
    };
    let root = sumi_kurafs::RootId {
        commit: SOURCE.commit,
        digest: [3; 32],
    };
    let (_, files) = world(&[("a", vec![1])]);
    let mut j = job(files);
    let id = |j: &Job, dest: &export::Identity| {
        export::resume_id(j, dir, root, [4; 16], None, dest, None)
    };
    let original = id(&j, &first);
    j.now_ns += 1000;
    assert_eq!(original, id(&j, &second));
    assert_ne!(original, id(&j, inspect(&mut disk(2)).unwrap().identity()));
    assert_ne!(original, id(&j, inspect(&mut mbr(1)).unwrap().identity()));
    let fork = sumi_kurafs::RootId {
        digest: [5; 32],
        ..root
    };
    let key =
        |r, install, home, fresh| export::resume_id(&j, dir, r, install, home, &second, fresh);
    assert_ne!(original, key(fork, [4; 16], None, None));
    assert_ne!(original, key(root, [5; 16], None, None));
    assert_ne!(original, key(root, [4; 16], Some([0; 16]), None));
    assert_ne!(original, key(root, [4; 16], None, Some([0; 16])));
    let changes: [fn(&mut Job); 6] = [
        |j| j.account += 1,
        |j| j.target.push("other".into()),
        |j| j.files[0].private = true,
        |j| j.files[0].file.obj = ObjId(3),
        |j| j.files[0].path[0].push(b'b'),
        |j| j.options.best_effort = true,
    ];
    for change in changes {
        let mut changed = j.clone();
        change(&mut changed);
        assert_ne!(original, id(&changed, &second));
    }
    // Pin the v2 serialization. Changing this value strands existing resumable jobs.
    assert_eq!(
        original,
        [
            55, 211, 145, 162, 246, 120, 96, 246, 200, 248, 53, 80, 64, 89, 38, 100
        ]
    );
}

#[test]
fn a_volume_moved_where_the_identity_cannot_see_it_is_stale() {
    // A GPT known by its backup header alone: its entries are not identity sectors, so a
    // partition moved there (to a new, valid volume) leaves the digest as it was. Opening
    // the volume finds it elsewhere than admitted: stale, nothing written.
    let mut img = gpt(6);
    img.data[512..1024].fill(0);
    let bay = Bay::new(img);
    let mut s = session(&bay);
    let mut d = bay.swap(disk(0));
    let sectors = d.data.len() / 512;
    let head = (sectors - 1) * 512;
    let entries = u64::from_le_bytes(d.data[head + 72..head + 80].try_into().unwrap()) as usize;
    let count = u32::from_le_bytes(d.data[head + 80..head + 84].try_into().unwrap()) as usize;
    let size = u32::from_le_bytes(d.data[head + 84..head + 88].try_into().unwrap()) as usize;
    let e = entries * 512;
    let first = u64::from_le_bytes(d.data[e + 32..e + 40].try_into().unwrap());
    let last = u64::from_le_bytes(d.data[e + 40..e + 48].try_into().unwrap());
    let moved = first + 16384;
    d.data[e + 32..e + 40].copy_from_slice(&moved.to_le_bytes());
    let crc = crc32(&d.data[e..e + count * size]);
    d.data[head + 88..head + 92].copy_from_slice(&crc.to_le_bytes());
    d.data[head + 16..head + 20].fill(0);
    let crc = crc32(&d.data[head..head + 92]);
    d.data[head + 16..head + 20].copy_from_slice(&crc.to_le_bytes());
    let len = (last - moved + 1) * 512;
    let mut v = MemDevice::new(vec![0u8; len as usize]);
    let mut p = mkfs::Params::new(len, 1);
    p.volume_id = 6;
    mkfs::format(&mut v, &p);
    let at = moved as usize * 512;
    d.data[at..at + len as usize].copy_from_slice(&v.data);
    bay.swap(d);
    // The disk now holds a usable volume at the new place.
    let now_seen = export::inspect(EXPORT_NODE, NoWrite(bay.clone()), &CTX).unwrap();
    assert_eq!(now_seen.identity().offset, moved * 512);
    let w = bay.writes();
    assert_eq!(
        s.open(Rule::UTC, T0 + 2).err(),
        Some(SessionError::Stale(Stale::Changed))
    );
    assert_eq!(bay.writes(), w);
}
