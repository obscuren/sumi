//! The export engine (KuraFS 6K-4, invariant K-E2) on host devices: `sumi-fat`'s in-memory
//! device, its independent oracle and test-only mkfs (shared from its tests), a scripted
//! source with damage and faults, and real Kura pools.

#![allow(clippy::single_range_in_vec_init)]

#[path = "../../../sumi-fat/tests/support/mod.rs"]
#[allow(unused_imports)]
mod fat;

mod admission;
mod cuts;
mod destination;
mod files;
mod guards;
mod kura;
mod pool;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use fat::{MemDevice, Node, Report as Oracle, check, mkfs};
use sumi_kurafs::{DamageKind, DamagedUnit, ObjId, Salvage, VolId};
use sumi_kurafs_serve::export::{
    self, Destination, FatDestination, FileRef, Job, Options, Report, Selected, Source,
    SourceFault, SourceId,
};
use sumi_tz::Rule;

pub const NOW: u64 = 1_766_140_200_000_000_000; // 2025-12-19 10:30 UTC
pub const JOB: [u8; 16] = [0xab; 16];
pub const SOURCE: SourceId = SourceId {
    pool: [0x51; 16],
    commit: 42,
};

/// One scripted source file.
#[derive(Clone, Default)]
pub struct FakeFile {
    pub data: Vec<u8>,
    /// Ranges no copy verifies (zeros in reads).
    pub unreadable: Vec<Range<u64>>,
    /// Sparse ranges (zeros in reads, and zeros in `data` too).
    pub holes: Vec<Range<u64>>,
    /// Every read fails with this.
    pub fault: Option<SourceFault>,
    /// Reads answer at most this many bytes of the file (a file shorter than selected).
    pub shorter: Option<u64>,
    /// A file that must never be read (its length only matters).
    pub never_read: bool,
}

impl FakeFile {
    pub fn new(data: Vec<u8>) -> Self {
        FakeFile {
            data,
            ..Default::default()
        }
    }

    /// The bytes a complete or partial export of it holds.
    pub fn exported(&self) -> Vec<u8> {
        let mut d = self.data.clone();
        for r in self.unreadable.iter().chain(&self.holes) {
            d[r.start as usize..r.end as usize].fill(0);
        }
        d
    }
}

fn clip(v: &[Range<u64>], r: &Range<u64>) -> Vec<Range<u64>> {
    v.iter()
        .filter_map(|x| {
            let s = x.start.max(r.start);
            let e = x.end.min(r.end);
            (s < e).then_some(s..e)
        })
        .collect()
}

/// A scripted source; counts reads per object.
#[derive(Clone, Default)]
pub struct FakeSource {
    pub files: BTreeMap<u64, FakeFile>,
    pub reads: Rc<RefCell<BTreeMap<u64, usize>>>,
    /// After this many reads in all, every read answers `Lost`.
    pub lost_after: Option<usize>,
}

impl Source for FakeSource {
    fn read(&mut self, file: FileRef, offset: u64, buf: &mut [u8]) -> Result<Salvage, SourceFault> {
        let total: usize = self.reads.borrow().values().sum();
        *self.reads.borrow_mut().entry(file.obj.0).or_default() += 1;
        if self.lost_after.is_some_and(|n| total >= n) {
            return Err(SourceFault::Lost);
        }
        let f = self.files.get(&file.obj.0).ok_or(SourceFault::NotFound)?;
        assert!(!f.never_read, "file {} must not be read", file.obj.0);
        if let Some(fault) = f.fault {
            return Err(fault);
        }
        let flen = f.shorter.unwrap_or(f.data.len() as u64);
        let end = (offset + buf.len() as u64).min(flen);
        if offset >= end {
            return Ok(Salvage::default());
        }
        let n = (end - offset) as usize;
        let r = offset..end;
        buf[..n].copy_from_slice(&f.data[offset as usize..end as usize]);
        let unreadable = clip(&f.unreadable, &r);
        let holes = clip(&f.holes, &r);
        for z in unreadable.iter().chain(&holes) {
            buf[(z.start - offset) as usize..(z.end - offset) as usize].fill(0);
        }
        // Verified: everything else, in order.
        let mut marks: Vec<Range<u64>> = unreadable.iter().chain(&holes).cloned().collect();
        marks.sort_by_key(|m| m.start);
        let mut verified = Vec::new();
        let mut at = offset;
        for m in &marks {
            if at < m.start {
                verified.push(at..m.start);
            }
            at = m.end;
        }
        if at < end {
            verified.push(at..end);
        }
        let damaged = f
            .unreadable
            .iter()
            .filter(|u| u.start < end && offset < u.end)
            .map(|u| DamagedUnit {
                extent: u.clone(),
                whole_extent: u.end - u.start > 4096,
                what: DamageKind::Checksum,
            })
            .collect();
        Ok(Salvage {
            len: n,
            verified,
            unreadable,
            holes,
            damaged,
        })
    }
}

/// Deterministic bytes.
pub fn pattern(seed: u64, len: usize) -> Vec<u8> {
    fat::pattern(seed, len)
}

/// A selected file at `path` (components split at `/`), object `obj`.
pub fn sel(path: &str, obj: u64, len: u64) -> Selected {
    Selected {
        path: path.split('/').map(|c| c.as_bytes().to_vec()).collect(),
        file: FileRef {
            vol: VolId(1),
            obj: ObjId(obj),
        },
        len,
        uid: 1000,
        gid: 1000,
        mode: 0o644,
        mtime_ns: NOW,
        private: false,
    }
}

/// A source and the matching job selection: `(path, data)` per file, objects from 10.
pub fn world(files: &[(&str, Vec<u8>)]) -> (FakeSource, Vec<Selected>) {
    let mut src = FakeSource::default();
    let mut sels = Vec::new();
    for (i, (p, d)) in files.iter().enumerate() {
        let obj = 10 + i as u64;
        src.files.insert(obj, FakeFile::new(d.clone()));
        sels.push(sel(p, obj, d.len() as u64));
    }
    (src, sels)
}

pub fn job(files: Vec<Selected>) -> Job {
    Job {
        id: JOB,
        source: SOURCE,
        target: vec!["Recovered".into()],
        files,
        now_ns: NOW,
        account: 1000,
        options: Options::default(),
    }
}

/// A fresh 36 MiB FAT32 volume (512-byte clusters).
pub fn fresh() -> MemDevice {
    MemDevice::new(mkfs::image(fat::SMALL, 1))
}

pub fn open(dev: &mut MemDevice) -> FatDestination<&mut MemDevice> {
    FatDestination::open(dev, Rule::UTC).expect("open the export disk")
}

/// Prepare and execute on `dev`.
pub fn export(dev: &mut MemDevice, src: &mut FakeSource, job: &Job) -> Report {
    let mut d = open(dev);
    let p = export::prepare(&mut d, job).expect("prepare");
    export::execute(src, d, job, p)
}

/// The oracle's view of the device.
pub fn oracle(dev: &MemDevice) -> Oracle {
    check(dev)
}

/// Every file below `/Recovered` on the oracle, by path.
pub fn files_below(r: &Oracle, top: &str) -> BTreeMap<String, Vec<u8>> {
    r.tree
        .iter()
        .filter_map(|(p, n)| match n {
            Node::File { data: Some(d), .. } if p.starts_with(top) => Some((p.clone(), d.clone())),
            _ => None,
        })
        .collect()
}

/// The job folder's name.
pub const FOLDER: &str = "ABABABAB.KEX";

pub fn is_record(path: &str) -> bool {
    path.contains(&format!("/{FOLDER}/")) && path.ends_with(".REC")
}

pub fn is_staging(path: &str) -> bool {
    path.contains(&format!("/{FOLDER}/")) && path.ends_with(".TMP")
}

/// A destination wrapper that records, for each final path, the operation count when the
/// flush after its rename returned (the moment the export published it).
pub struct Spy<'a> {
    pub inner: FatDestination<&'a mut MemDevice>,
    pub log: Rc<RefCell<Vec<fat::Op>>>,
    /// Paths renamed to since the last flush.
    pub pending: Vec<String>,
    /// Each published path (`/Recovered/d/x.txt`) and the operation count it was published at.
    pub published: Rc<RefCell<BTreeMap<String, usize>>>,
    /// The path of each directory handle seen (the root is the empty path).
    pub paths: Vec<(sumi_fat::Dir, String)>,
    /// `close` fails (after closing the volume) with this.
    pub fail_close: Option<export::DestFault>,
    /// The next this many writes reach the disk with their first byte flipped (a disk that
    /// corrupts data silently).
    pub flip: usize,
    /// The record write with this number (from 1) reaches the disk with its last byte flipped.
    pub flip_record: Option<usize>,
    pub records_written: usize,
    /// A flush after a rename fails (and does not reach the disk).
    pub fail_flush_after_rename: bool,
    /// A rename to a name ending in the first field fails with the second and does nothing.
    pub fail_rename: Option<(&'static str, export::DestFault)>,
    /// The record file made with this number (from 1) fails to be created with this fault.
    pub fail_record: Option<(usize, export::DestFault)>,
    pub records_created: usize,
    /// The staging file made with this number (from 1) fails to be created with this fault.
    pub fail_staging: Option<(usize, export::DestFault)>,
    /// Every staging file name created, in order (shared, so it outlives the run).
    pub staged: Rc<RefCell<Vec<String>>>,
    /// A write whose data starts with these bytes reaches the disk with its first byte
    /// flipped.
    pub flip_prefix: Option<&'static [u8]>,
    /// Reading back the file with this name answers `Damaged`, and from then on every change
    /// does too (as `sumi-fat` refuses changes after damage).
    pub damage_on_read: Option<&'static str>,
    pub latched: bool,
    /// `damaged` answers true, nothing else changes (a destination that reports damage
    /// without refusing changes itself).
    pub says_damaged: bool,
}

impl<'a> Spy<'a> {
    pub fn new(inner: FatDestination<&'a mut MemDevice>) -> Self {
        Spy {
            inner,
            log: Rc::default(),
            pending: Vec::new(),
            published: Rc::default(),
            paths: Vec::new(),
            fail_close: None,
            flip: 0,
            flip_record: None,
            records_written: 0,
            fail_flush_after_rename: false,
            fail_rename: None,
            fail_record: None,
            records_created: 0,
            fail_staging: None,
            staged: Rc::default(),
            flip_prefix: None,
            damage_on_read: None,
            latched: false,
            says_damaged: false,
        }
    }

    /// The path of `name` in `dir`.
    fn path(&self, dir: sumi_fat::Dir, name: &str) -> String {
        let above = self
            .paths
            .iter()
            .find(|(d, _)| *d == dir)
            .map_or("", |(_, p)| p.as_str());
        format!("{above}/{name}")
    }

    fn saw(&mut self, dir: sumi_fat::Dir, name: &str, made: sumi_fat::Dir) {
        let p = self.path(dir, name);
        if !self.paths.iter().any(|(d, _)| *d == made) {
            self.paths.push((made, p));
        }
    }

    fn change(&self) -> Result<(), export::DestFault> {
        if self.latched {
            Err(export::DestFault::Damaged)
        } else {
            Ok(())
        }
    }
}

impl Destination for Spy<'_> {
    type Dir = sumi_fat::Dir;
    type Writer = sumi_fat::FileWriter;
    fn revalidate(&mut self) -> Result<(), export::DestFault> {
        self.inner.revalidate()
    }
    fn limit_directory_entries(&mut self, limit: Option<usize>) {
        self.inner.limit_directory_entries(limit);
    }
    fn fidelity(&self) -> export::Fidelity {
        self.inner.fidelity()
    }
    fn root(&self) -> Self::Dir {
        self.inner.root()
    }
    fn map_name(&self, raw: &[u8]) -> (String, u8) {
        self.inner.map_name(raw)
    }
    fn valid(&self, name: &str) -> bool {
        self.inner.valid(name)
    }
    fn fold(&self, name: &str) -> String {
        self.inner.fold(name)
    }
    fn read_only(&self) -> bool {
        self.inner.read_only()
    }
    fn damaged(&self) -> bool {
        self.says_damaged || self.latched || self.inner.damaged()
    }
    fn bytes_for(&self, len: u64) -> u64 {
        self.inner.bytes_for(len)
    }
    fn free_bytes(&self) -> u64 {
        self.inner.free_bytes()
    }
    fn check_fits(&self, len: u64) -> Result<(), export::DestFault> {
        self.inner.check_fits(len)
    }
    fn list(&mut self, dir: Self::Dir) -> Result<Vec<export::DestEntry>, export::DestFault> {
        self.inner.list(dir)
    }
    fn lookup(
        &mut self,
        dir: Self::Dir,
        name: &str,
    ) -> Result<Option<export::DestEntry>, export::DestFault> {
        self.inner.lookup(dir, name)
    }
    fn matches_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        owner: export::FileOwner,
        mtime_ns: Option<u64>,
    ) -> Result<bool, export::DestFault> {
        self.inner.matches_file(dir, name, owner, mtime_ns)
    }
    fn open_dir(&mut self, dir: Self::Dir, name: &str) -> Result<Self::Dir, export::DestFault> {
        let d = self.inner.open_dir(dir, name)?;
        self.saw(dir, name, d);
        Ok(d)
    }
    fn create_dir(
        &mut self,
        dir: Self::Dir,
        name: &str,
        t: u64,
    ) -> Result<Self::Dir, export::DestFault> {
        self.change()?;
        let d = self.inner.create_dir(dir, name, t)?;
        self.saw(dir, name, d);
        Ok(d)
    }
    fn create(
        &mut self,
        dir: Self::Dir,
        name: &str,
        t: export::NewFile,
    ) -> Result<Self::Writer, export::DestFault> {
        self.change()?;
        if name.ends_with(".TMP") {
            self.staged.borrow_mut().push(name.to_string());
            if let Some((n, f)) = self.fail_staging
                && n == self.staged.borrow().len()
            {
                return Err(f);
            }
        }
        if name.ends_with(".REC") {
            self.records_created += 1;
            if let Some((n, f)) = self.fail_record
                && n == self.records_created
            {
                return Err(f);
            }
        }
        self.inner.create(dir, name, t)
    }
    fn write(&mut self, w: &mut Self::Writer, data: &[u8]) -> Result<(), export::DestFault> {
        self.change()?;
        let record = data.starts_with(b"SUMIEXPR");
        if record {
            self.records_written += 1;
        }
        if record && self.flip_record == Some(self.records_written) {
            let mut d = data.to_vec();
            d[data.len() - 1] ^= 1;
            return self.inner.write(w, &d);
        }
        if self.flip_prefix.is_some_and(|p| data.starts_with(p)) {
            let mut d = data.to_vec();
            d[0] ^= 1;
            return self.inner.write(w, &d);
        }
        if self.flip > 0 && !data.is_empty() && !record {
            self.flip -= 1;
            let mut d = data.to_vec();
            d[0] ^= 1;
            return self.inner.write(w, &d);
        }
        self.inner.write(w, data)
    }
    fn finish(&mut self, w: Self::Writer) -> Result<(), export::DestFault> {
        self.change()?;
        self.inner.finish(w)
    }
    fn abort(&mut self, w: Self::Writer) -> Result<(), export::DestFault> {
        // `sumi-fat` refuses an abort, like any change, once it found damage.
        self.change()?;
        self.inner.abort(w)
    }
    fn read_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        sink: &mut dyn FnMut(&[u8]),
    ) -> Result<u64, export::DestFault> {
        if self.damage_on_read == Some(name) {
            self.latched = true;
            return Err(export::DestFault::Damaged);
        }
        self.inner.read_file(dir, name, sink)
    }
    fn rename(
        &mut self,
        a: Self::Dir,
        from: &str,
        b: Self::Dir,
        to: &str,
    ) -> Result<(), export::DestFault> {
        self.change()?;
        if let Some((suffix, f)) = self.fail_rename
            && to.ends_with(suffix)
        {
            return Err(f);
        }
        self.inner.rename(a, from, b, to)?;
        let p = self.path(b, to);
        self.pending.push(p);
        Ok(())
    }
    fn remove(&mut self, dir: Self::Dir, name: &str) -> Result<(), export::DestFault> {
        self.change()?;
        self.inner.remove(dir, name)
    }
    fn flush(&mut self) -> Result<(), export::DestFault> {
        self.change()?;
        if self.fail_flush_after_rename && !self.pending.is_empty() {
            return Err(export::DestFault::Lost);
        }
        self.inner.flush()?;
        let at = self.log.borrow().len();
        for n in self.pending.drain(..) {
            self.published.borrow_mut().entry(n).or_insert(at);
        }
        Ok(())
    }
    fn close(self) -> Result<(), export::DestFault> {
        self.inner.close()?;
        match self.fail_close {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }
}

/// What a FAT checker does to a cut volume, enough for the writer to open it again: takes
/// the first FAT, frees every allocated cluster no chain from the root's tree reaches, copies
/// it over the other FATs and marks the volume clean. Orphan long-name parts are left (the
/// writer reads past them; the oracle still names them). (Windows' `chkdsk` and Linux's
/// `fsck.fat` repair both copies; macOS's `fsck_msdos` repairs only the first, and such a
/// volume stays refused, K-E1.)
pub fn repair(img: &mut [u8]) {
    let u16le = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let u32le = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let bps = u16le(img, 11);
    let spc = img[13] as usize;
    let reserved = u16le(img, 14);
    let nfats = img[16] as usize;
    let total = u32le(img, 32) as usize;
    let fatsz = u32le(img, 36) as usize;
    let root = u32le(img, 44);
    let fat0 = reserved * bps;
    let first_data = reserved + nfats * fatsz;
    let max = ((total - first_data) / spc + 1) as u32;
    let next = |img: &[u8], c: u32| u32le(img, fat0 + 4 * c as usize) & 0x0FFF_FFFF;
    let cb = bps * spc;
    let at = |c: u32| (first_data + (c as usize - 2) * spc) * bps;
    let mut seen = vec![false; max as usize + 1];
    let chain = |img: &[u8], first: u32, seen: &mut Vec<bool>| -> Vec<u32> {
        let mut v = Vec::new();
        let mut c = first;
        while (2..=max).contains(&c) && !seen[c as usize] {
            seen[c as usize] = true;
            v.push(c);
            c = next(img, c);
        }
        v
    };
    let mut dirs = vec![root];
    while let Some(d) = dirs.pop() {
        for c in chain(img, d, &mut seen) {
            for e in img[at(c)..at(c) + cb].chunks(32) {
                if e[0] == 0 {
                    break;
                }
                if e[0] == 0xE5 || e[11] == 0x0F || e[11] & 0x08 != 0 || e[0] == b'.' {
                    continue;
                }
                let first = (u16le(e, 20) as u32) << 16 | u16le(e, 26) as u32;
                if e[11] & 0x10 != 0 {
                    dirs.push(first);
                } else {
                    chain(img, first, &mut seen);
                }
            }
        }
    }
    for c in 2..=max {
        let o = fat0 + 4 * c as usize;
        let v = u32le(img, o);
        if v & 0x0FFF_FFFF != 0 && v & 0x0FFF_FFFF != 0x0FFF_FFF7 && !seen[c as usize] {
            img[o..o + 4].copy_from_slice(&(v & 0xF000_0000).to_le_bytes());
        }
    }
    let o = fat0 + 4;
    let v = u32le(img, o) | 0x0800_0000;
    img[o..o + 4].copy_from_slice(&v.to_le_bytes());
    let first: Vec<u8> = img[fat0..fat0 + fatsz * bps].to_vec();
    for k in 1..nfats {
        let at = fat0 + k * fatsz * bps;
        img[at..at + fatsz * bps].copy_from_slice(&first);
    }
}

/// Writes `body` as `name` in `dir` below the root of `dev` (directories made if missing).
pub fn plant(dev: &mut MemDevice, dir: &[&str], name: &str, body: &[u8]) {
    let mut vol = sumi_fat::Volume::open(&mut *dev).unwrap();
    let mut d = vol.root();
    for c in dir {
        d = match vol.open_dir(d, c) {
            Ok(x) => x,
            Err(_) => vol.create_dir(d, c, fat::t0()).unwrap(),
        };
    }
    fat::put(&mut vol, d, name, body, 100);
    vol.close().unwrap();
}

/// Removes the file `name` in `dir` below the root of `dev` (as a user would).
pub fn rm(dev: &mut MemDevice, dir: &[&str], name: &str) {
    let mut vol = sumi_fat::Volume::open(&mut *dev).unwrap();
    let mut d = vol.root();
    for c in dir {
        d = vol.open_dir(d, c).unwrap();
    }
    vol.remove_file(d, name).unwrap();
    vol.close().unwrap();
}

/// The GPT basic data partition type.
pub const BASIC: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];

/// The CRC-32 GPT headers and tables carry.
pub fn crc32(b: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &x in b {
        c ^= u32::from(x);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}
