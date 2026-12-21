//! The FAT32 export disk: finding the volume on the device ([`probe`]), refusing what recovery
//! must not write to, and [`FatDestination`], the [`Destination`] over `sumi-fat`.
//!
//! [`probe`] reads only. It refuses a device holding a Kura pool (a Kura label at the start or
//! end of the device, or a GPT partition of the Kura type): an export never writes over a
//! pool, and installation media is a Kura pool (Q15). It then finds the FAT32 volume: the whole
//! device (a boot sector at byte 0), the one FAT32 partition of an MBR (types 0x0B and 0x0C),
//! or the one basic data partition of a GPT. Two candidates (two basic data partitions, a
//! GPT signature on either copy together with a boot sector at byte 0, or a boot sector at
//! byte 0 whose MBR table area names an in-range FAT32 partition that starts with a boot
//! sector of its own), overlapping MBR or GPT
//! partitions, a partition past the device's end or a GPT that does not check out are refused
//! as ambiguous.
//! Nothing is ever formatted: no FAT32 volume is [`OpenRefusal::NotFat32`].
//!
//! [`FatDestination::open`] opens the volume with [`Volume::open`] only. A volume whose FAT
//! copies disagree is refused with [`OpenRefusal::ReExport`], by `open` and
//! [`FatDestination::open_to_check`] alike: owner ruling 2026-12-19, recovery never opens or
//! trusts such a volume, and the way out is to export again. A dirty volume, or one with disk
//! errors recorded, whose copies agree is refused for writing ([`OpenRefusal::NeedsCheck`]) and
//! opened read-only by `open_to_check` for restart validation only. Writes
//! require a clean disk and a new admission (D07).
//! [`Volume::open_trusting_first_fat`] is never used: a volume `fsck_msdos` left with copies
//! that disagree is refused like any other (owner ruling 2026-12-19, above).
//!
//! A read that finds damage (`sumi-fat`'s [`sumi_fat::Error::Corrupt`]: a file whose chain
//! does not cover its length, a directory that does not read) is [`DestFault::Damaged`] for
//! that entry alone; `sumi-fat` then refuses every change to the volume, since a FAT that
//! lies about one chain may lie about free clusters, and [`FatDestination`] says so
//! ([`Destination::damaged`]). Device errors are [`DestFault::Lost`].

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sumi_fat::{CheckReason, Device, DeviceError, FileTimes, FileWriter, Timestamp, Volume};
use sumi_kurafs::format::LABEL_MAGIC;
use sumi_kurafs::gpt::KURA_POOL_TYPE;
use sumi_kurafs::{BLOCK, Disk, DiskError};
use sumi_tz::Rule;

use super::admit::Layout;
use super::dest::{DestEntry, DestFault, Destination, Fidelity, NewFile};

const SECTOR: u64 = sumi_fat::SECTOR as u64;

/// The GPT type of a Microsoft basic data partition (`ebd0a0a2-b9e5-4433-87c0-68b6b72699c7`),
/// as GPT stores it.
const BASIC_DATA_TYPE: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];

/// Why a device cannot be the export disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenRefusal {
    /// It holds a Kura pool (installation media is one). [`FatDestination`] never writes one;
    /// admission ([`super::inspect`]) then asks whether it is a Kura export disk
    /// ([`super::KuraDestination`]), and refuses it with this when it is not.
    KuraPool,
    /// No FAT32 volume on it. Nothing is ever formatted.
    NotFat32,
    /// More than one candidate volume, overlapping or out-of-range partitions, or a partition
    /// table that does not check out.
    Ambiguous,
    /// A FAT volume this writer cannot use: a bad boot sector or FSInfo, FAT12 or FAT16, or
    /// FAT mirroring turned off.
    BadVolume,
    /// The volume's FAT copies disagree (owner ruling 2026-12-19): recovery neither opens nor
    /// trusts it, not even to read; export again to a freshly formatted disk. Always
    /// `ReExport(CheckReason::FatMismatch)`.
    ReExport(CheckReason),
    /// The volume's FAT copies agree but it is not closed cleanly (`Dirty`) or records disk
    /// errors (`HardErrors`). [`FatDestination::open_to_check`] opens it
    /// read-only so [`super::prepare_verified`] can compare earlier
    /// copies with the authorized source and completion record (D07).
    NeedsCheck(CheckReason),
    /// The device failed while it was probed.
    Device(DeviceError),
}

impl OpenRefusal {
    /// The sentence 6K-6 shows.
    pub fn message(&self) -> &'static str {
        match self {
            OpenRefusal::KuraPool => {
                "This disk holds a Kura pool that is not an export disk (a system disk, \
                 installation media, another pool, or one that does not open). An export \
                 writes to a Kura pool only when it holds one volume, named export, and \
                 nothing else: choose another disk."
            }
            OpenRefusal::NotFat32 => {
                "No FAT32 volume was found on this disk. Recovery never formats a disk: format \
                 it as FAT32 on another computer, then export again."
            }
            OpenRefusal::Ambiguous => {
                "This disk's layout is ambiguous (more than one FAT32 volume, a partition table \
                 and a volume at the start of the disk, overlapping partitions, or a damaged \
                 table). Recovery does not guess: use a disk with one FAT32 volume."
            }
            OpenRefusal::BadVolume => {
                "This disk's FAT volume cannot be used (FAT12 or FAT16, a damaged boot sector, \
                 or an unsupported layout). Format it as FAT32 on another computer, then \
                 export again."
            }
            OpenRefusal::ReExport(_) => {
                "This export disk's two FAT copies disagree (an export was cut off). Recovery \
                 does not trust it: format it on another computer and export again."
            }
            OpenRefusal::NeedsCheck(CheckReason::HardErrors) => {
                "This export disk has recorded disk errors. Recovery does not write to it: \
                 what an earlier export left on it can still be checked, but to go on, use \
                 another disk or format it on another computer, and export again."
            }
            OpenRefusal::NeedsCheck(_) => {
                "This export disk was not closed cleanly (an export was cut off, or the disk \
                 was removed while in use). Recovery does not write to it: the files an \
                 earlier export finished can still be checked, but to go on, format it on \
                 another computer and export again."
            }
            OpenRefusal::Device(_) => "The disk failed while it was being read.",
        }
    }
}

/// `sumi_kurafs::gpt` over a FAT device, for the probe's reads.
pub(crate) struct AsDisk<'a, Dv: Device>(pub(crate) &'a mut Dv);

impl<Dv: Device> Disk for AsDisk<'_, Dv> {
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.0.read(off, buf).map_err(|e| match e {
            DeviceError::Io => DiskError::Io,
            DeviceError::Gone => DiskError::Gone,
            DeviceError::OutOfRange => DiskError::OutOfRange,
            DeviceError::Unaligned => DiskError::Unaligned,
        })
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
        Err(DiskError::Io)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        Err(DiskError::Io)
    }
}

fn disk_refusal(e: DiskError) -> OpenRefusal {
    OpenRefusal::Device(match e {
        DiskError::Io => DeviceError::Io,
        DiskError::Gone => DeviceError::Gone,
        DiskError::OutOfRange => DeviceError::OutOfRange,
        DiskError::Unaligned => DeviceError::Unaligned,
    })
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    match b.get(at..at + 4) {
        Some(&[a, c, d, e]) => u32::from_le_bytes([a, c, d, e]),
        _ => 0,
    }
}

/// Where the FAT32 volume is on a device: `(byte offset, byte length)`. Reads only (module
/// docs for what is refused).
pub fn probe<Dv: Device>(dev: &mut Dv) -> Result<(u64, u64), OpenRefusal> {
    locate(dev).map(|(offset, len, _)| (offset, len))
}

/// [`probe`], with the layout the volume was found in.
pub(crate) fn locate<Dv: Device>(dev: &mut Dv) -> Result<(u64, u64, Layout), OpenRefusal> {
    let size = dev.size();
    if size < 2 * SECTOR {
        return Err(OpenRefusal::NotFat32);
    }
    // A raw Kura pool: a label at block 0 or at the device's last block.
    let block = BLOCK as u64;
    if size >= block {
        let mut b = vec![0u8; BLOCK];
        for at in [0, (size / block - 1) * block] {
            dev.read(at, &mut b).map_err(OpenRefusal::Device)?;
            if b.get(..8) == Some(&LABEL_MAGIC[..]) {
                return Err(OpenRefusal::KuraPool);
            }
        }
    }
    let mut s0 = vec![0u8; sumi_fat::SECTOR];
    dev.read(0, &mut s0).map_err(OpenRefusal::Device)?;
    let mut s1 = vec![0u8; sumi_fat::SECTOR];
    let mut gpt = false;
    for at in [SECTOR, (size / SECTOR - 1) * SECTOR] {
        dev.read(at, &mut s1).map_err(OpenRefusal::Device)?;
        gpt |= s1.get(..8) == Some(&b"EFI PART"[..]);
    }
    let signed = s0.get(510..512) == Some(&[0x55, 0xAA][..]);
    // A boot sector at byte 0: the whole device is the volume (`Volume::open` judges it).
    let boot = boot_sector(&s0);
    if gpt {
        // A GPT signature and a volume at byte 0 (a disk formatted whole over an old GPT, or
        // the other way): which one is current cannot be told, so neither is guessed.
        if boot {
            return Err(OpenRefusal::Ambiguous);
        }
        return probe_gpt(dev).map(|(o, l)| (o, l, Layout::Gpt));
    }
    if !signed {
        return Err(OpenRefusal::NotFat32);
    }
    if boot {
        // Its boot code where an MBR keeps its table: an entry there naming a FAT32
        // partition in range that holds a boot sector of its own is a partitioned disk
        // formatted whole over (or the other way): two live-looking volumes overlap, and
        // which one is current cannot be told.
        let sectors = size / SECTOR;
        for i in 0..4 {
            let e = 446 + 16 * i;
            if !matches!(s0.get(e + 4), Some(0x0B | 0x0C)) {
                continue;
            }
            let start = u64::from(u32_at(&s0, e + 8));
            let count = u64::from(u32_at(&s0, e + 12));
            if start == 0 || count == 0 || start.saturating_add(count) > sectors {
                continue;
            }
            dev.read(start * SECTOR, &mut s1)
                .map_err(OpenRefusal::Device)?;
            if boot_sector(&s1) {
                return Err(OpenRefusal::Ambiguous);
            }
        }
        return Ok((0, size, Layout::Whole));
    }
    // A protective MBR without a GPT signature on either copy: a damaged GPT.
    if (0..4).any(|i| s0.get(446 + 16 * i + 4) == Some(&0xEE)) {
        return Err(OpenRefusal::Ambiguous);
    }
    probe_mbr(&s0, size).map(|(o, l)| (o, l, Layout::Mbr))
}

/// Whether `s` reads as a FAT boot sector: signed, a jump instruction first, and a sector size
/// FAT allows (`Volume::open` judges the rest).
fn boot_sector(s: &[u8]) -> bool {
    let signed = s.get(510..512) == Some(&[0x55, 0xAA][..]);
    let jump = matches!(s.first(), Some(0xEB | 0xE9));
    let bps = u16::from_le_bytes([
        s.get(11).copied().unwrap_or(0),
        s.get(12).copied().unwrap_or(0),
    ]);
    signed && jump && matches!(bps, 512 | 1024 | 2048 | 4096)
}

fn probe_gpt<Dv: Device>(dev: &mut Dv) -> Result<(u64, u64), OpenRefusal> {
    use sumi_kurafs::gpt::{GptError, partitions};
    let mut d = AsDisk(dev);
    let parts = partitions(&mut d).map_err(|e| match e {
        GptError::Disk(e) => disk_refusal(e),
        GptError::NoGpt | GptError::Damaged => OpenRefusal::Ambiguous,
    })?;
    if parts.iter().any(|p| p.0 == KURA_POOL_TYPE) {
        return Err(OpenRefusal::KuraPool);
    }
    // Overlapping partitions: the table does not say where anything is.
    for (i, a) in parts.iter().enumerate() {
        if parts
            .iter()
            .skip(i + 1)
            .any(|b| a.1 < b.1.saturating_add(b.2) && b.1 < a.1.saturating_add(a.2))
        {
            return Err(OpenRefusal::Ambiguous);
        }
    }
    let mut basic = parts.iter().filter(|p| p.0 == BASIC_DATA_TYPE);
    let (Some(&(_, start, len)), None) = (basic.next(), basic.next()) else {
        return Err(if parts.iter().any(|p| p.0 == BASIC_DATA_TYPE) {
            OpenRefusal::Ambiguous
        } else {
            OpenRefusal::NotFat32
        });
    };
    let mut b = vec![0u8; BLOCK.min(len as usize).max(sumi_fat::SECTOR)];
    d.0.read(start, &mut b).map_err(OpenRefusal::Device)?;
    if b.get(..8) == Some(&LABEL_MAGIC[..]) {
        return Err(OpenRefusal::KuraPool);
    }
    Ok((start, len))
}

/// The one FAT32 partition of an MBR (primary entries only).
fn probe_mbr(s0: &[u8], size: u64) -> Result<(u64, u64), OpenRefusal> {
    let sectors = size / SECTOR;
    let mut used: Vec<(u64, u64)> = Vec::new();
    let mut fat = Vec::new();
    for i in 0..4 {
        let e = 446 + 16 * i;
        let kind = s0.get(e + 4).copied().unwrap_or(0);
        if kind == 0 {
            continue;
        }
        let start = u64::from(u32_at(s0, e + 8));
        let count = u64::from(u32_at(s0, e + 12));
        if start == 0 || count == 0 || start + count > sectors {
            return Err(OpenRefusal::Ambiguous);
        }
        if used
            .iter()
            .any(|&(s, c)| start < s + c && s < start + count)
        {
            return Err(OpenRefusal::Ambiguous);
        }
        used.push((start, count));
        if matches!(kind, 0x0B | 0x0C) {
            fat.push((start * SECTOR, count * SECTOR));
        }
    }
    match fat.as_slice() {
        [one] => Ok(*one),
        [] => Err(OpenRefusal::NotFat32),
        _ => Err(OpenRefusal::Ambiguous),
    }
}

/// A byte range of a device as a device of its own (the FAT partition).
pub(crate) struct Window<Dv: Device> {
    dev: Dv,
    offset: u64,
    len: u64,
}

impl<Dv: Device> Window<Dv> {
    /// `offset` and `len` are multiples of the sector and inside the device.
    pub(crate) fn new(dev: Dv, offset: u64, len: u64) -> Result<Self, OpenRefusal> {
        let end = offset.checked_add(len).ok_or(OpenRefusal::Ambiguous)?;
        if !offset.is_multiple_of(SECTOR) || !len.is_multiple_of(SECTOR) || end > dev.size() {
            return Err(OpenRefusal::Ambiguous);
        }
        Ok(Window { dev, offset, len })
    }

    fn at(&self, off: u64, n: usize) -> Result<u64, DeviceError> {
        let end = off.checked_add(n as u64).ok_or(DeviceError::OutOfRange)?;
        if end > self.len {
            return Err(DeviceError::OutOfRange);
        }
        Ok(self.offset + off)
    }
}

impl<Dv: Device> Device for Window<Dv> {
    fn revalidate(&mut self) -> Result<(), DeviceError> {
        self.dev.revalidate()
    }

    fn size(&self) -> u64 {
        self.len
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        let at = self.at(off, buf.len())?;
        self.dev.read(at, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        let at = self.at(off, buf.len())?;
        self.dev.write(at, buf)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        self.dev.flush()
    }
    fn generation(&self) -> Option<u64> {
        self.dev.generation()
    }
}

/// A FAT32 export disk (module docs).
pub struct FatDestination<Dv: Device> {
    vol: Volume<Window<Dv>>,
    /// Where the probe found the volume: byte offset, length and layout.
    placed: (u64, u64, Layout),
    zone: Rule,
    read_only: bool,
    /// `sumi-fat` answered [`sumi_fat::Error::Corrupt`]: it refuses every change since.
    damaged: bool,
}

fn refusal(e: sumi_fat::Error) -> OpenRefusal {
    use sumi_fat::Error as E;
    match e {
        E::NeedsCheck(CheckReason::FatMismatch) => OpenRefusal::ReExport(CheckReason::FatMismatch),
        E::NeedsCheck(r) => OpenRefusal::NeedsCheck(r),
        E::Device(d) => OpenRefusal::Device(d),
        E::NotFat32 => OpenRefusal::NotFat32,
        _ => OpenRefusal::BadVolume,
    }
}

/// A `sumi-fat` error as the engine sees it. `damaged`: a read found damage before, so
/// `sumi-fat` answers [`sumi_fat::Error::Failed`] to every change because of it.
pub(crate) fn fault(e: sumi_fat::Error, damaged: bool) -> DestFault {
    use sumi_fat::Error as E;
    match e {
        // `sumi-fat` stops every change after it (its `guard`), not every read.
        E::Corrupt(_) => DestFault::Damaged,
        E::Failed if damaged => DestFault::Damaged,
        E::NoSpace => DestFault::NoSpace,
        E::FileTooLarge => DestFault::TooLarge,
        E::Exists => DestFault::Exists,
        E::NotFound => DestFault::NotFound,
        E::NameTooLong | E::InvalidName(_) => DestFault::Name,
        E::IsDir => DestFault::IsDir,
        E::NotDir => DestFault::NotDir,
        E::DirectoryFull => DestFault::DirectoryFull,
        E::DirectoryLimit => DestFault::DirectoryLimit,
        E::Stale => DestFault::Stale,
        E::ReadOnly => DestFault::ReadOnly,
        E::WritersOpen => DestFault::WritersOpen,
        E::Device(_)
        | E::Failed
        | E::BadBpb(_)
        | E::NotFat32
        | E::Unsupported
        | E::NeedsCheck(_) => DestFault::Lost,
    }
}

impl<Dv: Device> FatDestination<Dv> {
    /// Probes `dev` ([`probe`]) and opens its FAT32 volume for writing; `zone` turns source
    /// times (UTC) into the local times FAT stores. Writes nothing.
    ///
    /// Refuses a volume whose FAT copies disagree ([`OpenRefusal::ReExport`]) and one that
    /// is dirty ([`OpenRefusal::NeedsCheck`]; [`FatDestination::open_to_check`] can
    /// still validate it). Never takes one FAT copy over the other.
    pub fn open(mut dev: Dv, zone: Rule) -> Result<Self, OpenRefusal> {
        let placed = locate(&mut dev)?;
        let (offset, len, _) = placed;
        let vol = Volume::open(Window::new(dev, offset, len)?).map_err(refusal)?;
        Ok(FatDestination {
            vol,
            placed,
            zone,
            read_only: false,
            damaged: false,
        })
    }

    /// Probes `dev` and opens its FAT32 volume read-only, for restart validation
    /// ([`super::check`]) only: every change answers [`DestFault::ReadOnly`] and
    /// [`super::execute`] refuses it ([`super::Stop::ReadOnly`]). Accepts a volume that is dirty or has disk errors
    /// recorded, but only once the writer's open has compared the FAT copies and found them
    /// equal: copies that disagree are [`OpenRefusal::ReExport`] here too. Writes nothing.
    pub fn open_to_check(mut dev: Dv, zone: Rule) -> Result<Self, OpenRefusal> {
        let placed = locate(&mut dev)?;
        let (offset, len, _) = placed;
        let mut w = Window::new(dev, offset, len)?;
        // `Volume::open` compares every FAT copy before it reads the volume's flags, so a
        // `Dirty` or `HardErrors` answer means the copies agree.
        match Volume::open(&mut w) {
            Ok(_)
            | Err(sumi_fat::Error::NeedsCheck(CheckReason::Dirty))
            | Err(sumi_fat::Error::NeedsCheck(CheckReason::HardErrors)) => {}
            Err(e) => return Err(refusal(e)),
        }
        let vol = Volume::open_read_only(w).map_err(refusal)?;
        Ok(FatDestination {
            vol,
            placed,
            zone,
            read_only: true,
            damaged: false,
        })
    }

    /// Where the probe found the volume: byte offset, length and layout.
    pub(crate) fn placed(&self) -> (u64, u64, Layout) {
        self.placed
    }

    /// The volume's geometry and free space.
    pub fn info(&self) -> sumi_fat::Info {
        self.vol.info()
    }

    fn times(&self, mtime_ns: u64) -> FileTimes {
        let secs = (mtime_ns / 1_000_000_000) as i64;
        let nanos = (mtime_ns % 1_000_000_000) as u32;
        let local = secs.saturating_add(i64::from(self.zone.local(secs).offset_seconds));
        FileTimes::all(Timestamp::from_unix(local, nanos).0)
    }

    /// A `sumi-fat` answer as the engine sees it, noting damage ([`DestFault::Damaged`]).
    fn seen<T>(&mut self, r: Result<T, sumi_fat::Error>) -> Result<T, DestFault> {
        r.map_err(|e| {
            if matches!(e, sumi_fat::Error::Corrupt(_)) {
                self.damaged = true;
            }
            fault(e, self.damaged)
        })
    }

    fn entry(e: &sumi_fat::Entry) -> DestEntry {
        DestEntry {
            name: e.name.clone(),
            alias: e.has_long_name().then(|| e.short_name()),
            is_dir: e.is_dir(),
            len: e.len(),
        }
    }
}

impl<Dv: Device> Destination for FatDestination<Dv> {
    type Dir = sumi_fat::Dir;
    type Writer = FileWriter;

    fn revalidate(&mut self) -> Result<(), DestFault> {
        self.vol.revalidate_device().map_err(|_| DestFault::Lost)
    }

    fn limit_directory_entries(&mut self, limit: Option<usize>) {
        self.vol.limit_directory_entries(limit);
    }

    fn fidelity(&self) -> Fidelity {
        Fidelity {
            owner: false,
            mode: false,
            time_step_ns: 2_000_000_000,
            local_time: true,
            max_file: sumi_fat::MAX_FILE_SIZE,
            max_name: sumi_fat::MAX_NAME_UNITS,
            name_bytes: false,
        }
    }

    fn root(&self) -> Self::Dir {
        self.vol.root()
    }

    fn map_name(&self, raw: &[u8]) -> (String, u8) {
        let m = sumi_fat::name::map(raw);
        (m.name, m.changes)
    }

    fn valid(&self, name: &str) -> bool {
        sumi_fat::name::validate(name).is_ok()
    }

    fn fold(&self, name: &str) -> String {
        sumi_fat::name::fold(name).into_iter().collect()
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn damaged(&self) -> bool {
        self.damaged
    }

    fn bytes_for(&self, len: u64) -> u64 {
        self.vol.bytes_for(len)
    }

    fn free_bytes(&self) -> u64 {
        self.vol.info().free_bytes()
    }

    fn check_fits(&self, len: u64) -> Result<(), DestFault> {
        self.vol.check_fits(len).map_err(|e| fault(e, self.damaged))
    }

    fn list(&mut self, dir: Self::Dir) -> Result<Vec<DestEntry>, DestFault> {
        let r = self.vol.list(dir);
        Ok(self.seen(r)?.iter().map(Self::entry).collect())
    }

    fn lookup(&mut self, dir: Self::Dir, name: &str) -> Result<Option<DestEntry>, DestFault> {
        let r = self.vol.lookup(dir, name);
        Ok(self.seen(r)?.as_ref().map(Self::entry))
    }

    fn matches_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        _owner: super::FileOwner,
        mtime_ns: Option<u64>,
    ) -> Result<bool, DestFault> {
        let r = self.vol.lookup(dir, name);
        let Some(entry) = self.seen(r)? else {
            return Ok(false);
        };
        // A short alias may still resolve after loss of the intended
        // name. Compare the stored name and FAT's local two-second time.
        Ok(!entry.is_dir()
            && entry.name == name
            && mtime_ns.is_none_or(|t| {
                entry
                    .modified()
                    .is_some_and(|got| got.to_unix() == (self.times(t).modified.to_unix() & !1))
            }))
    }

    fn open_dir(&mut self, dir: Self::Dir, name: &str) -> Result<Self::Dir, DestFault> {
        let r = self.vol.open_dir(dir, name);
        self.seen(r)
    }

    fn create_dir(
        &mut self,
        dir: Self::Dir,
        name: &str,
        mtime_ns: u64,
    ) -> Result<Self::Dir, DestFault> {
        let t = self.times(mtime_ns);
        let r = self.vol.create_dir(dir, name, t);
        self.seen(r)
    }

    fn create(
        &mut self,
        dir: Self::Dir,
        name: &str,
        new: NewFile,
    ) -> Result<Self::Writer, DestFault> {
        let t = self.times(new.mtime_ns);
        let r = self.vol.create_file(dir, name, t);
        self.seen(r)
    }

    fn write(&mut self, w: &mut Self::Writer, data: &[u8]) -> Result<(), DestFault> {
        let r = self.vol.write(w, data);
        self.seen(r)
    }

    fn finish(&mut self, w: Self::Writer) -> Result<(), DestFault> {
        let r = self.vol.finish(w).map(|_| ());
        self.seen(r)
    }

    fn abort(&mut self, w: Self::Writer) -> Result<(), DestFault> {
        let r = self.vol.abort(w);
        self.seen(r)
    }

    fn read_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        sink: &mut dyn FnMut(&[u8]),
    ) -> Result<u64, DestFault> {
        let e = {
            let r = self.vol.lookup(dir, name);
            self.seen(r)
        }?
        .ok_or(DestFault::NotFound)?;
        let mut reader = {
            let r = self.vol.open_reader(&e);
            self.seen(r)
        }?;
        let mut buf = vec![0u8; super::DEFAULT_CHUNK];
        let mut total = 0u64;
        loop {
            let n = {
                let r = self.vol.read(&mut reader, &mut buf);
                self.seen(r)
            }?;
            if n == 0 {
                break;
            }
            sink(buf.get(..n).ok_or(DestFault::Lost)?);
            total += n as u64;
        }
        if total != e.len() {
            // `sumi-fat` reads to the length it gave; short means the entry does not add up,
            // and the disk is treated as damaged like any other entry that does not read.
            self.damaged = true;
            return Err(DestFault::Damaged);
        }
        Ok(total)
    }

    fn rename(
        &mut self,
        from_dir: Self::Dir,
        from: &str,
        to_dir: Self::Dir,
        to: &str,
    ) -> Result<(), DestFault> {
        let r = self.vol.rename_file(from_dir, from, to_dir, to);
        self.seen(r)
    }

    fn remove(&mut self, dir: Self::Dir, name: &str) -> Result<(), DestFault> {
        let r = self.vol.remove_file(dir, name);
        self.seen(r)
    }

    fn flush(&mut self) -> Result<(), DestFault> {
        let r = self.vol.flush();
        self.seen(r)
    }

    fn close(self) -> Result<(), DestFault> {
        let damaged = self.damaged;
        self.vol.close().map(|_| ()).map_err(|e| fault(e, damaged))
    }
}
