//! Test devices: an in-memory disk with fault injection, a sparse disk for very large volumes,
//! and a recorder that replays any prefix of the writes as a power cut would leave them.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use sumi_fat::{Device, DeviceError, SECTOR};

use super::oracle::Image;

fn check(off: u64, len: usize, size: u64) -> Result<(), DeviceError> {
    if !off.is_multiple_of(SECTOR as u64) || !len.is_multiple_of(SECTOR) {
        return Err(DeviceError::Unaligned);
    }
    if off + len as u64 > size {
        return Err(DeviceError::OutOfRange);
    }
    Ok(())
}

/// One operation the device saw.
#[derive(Clone, Debug)]
pub enum Op {
    Write(u64, Vec<u8>),
    Flush,
}

/// Faults a test switches on, even after the device moved into a volume.
#[derive(Default)]
pub struct Faults {
    /// Fail the write with this index (0 = the next write), counted from when it is set.
    pub write_at: Cell<Option<usize>>,
    /// Fail every flush.
    pub flush: Cell<bool>,
    /// Every call fails with `Gone`.
    pub gone: Cell<bool>,
}

/// A disk in memory. Counts writes and flushes, can record every operation, and can fail.
#[derive(Clone)]
pub struct MemDevice {
    pub data: Vec<u8>,
    pub writes: usize,
    pub flushes: usize,
    /// Every operation, when recording.
    pub log: Option<Rc<RefCell<Vec<Op>>>>,
    /// Shared by clones.
    pub faults: Rc<Faults>,
}

impl MemDevice {
    pub fn new(data: Vec<u8>) -> Self {
        MemDevice {
            data,
            writes: 0,
            flushes: 0,
            log: None,
            faults: Rc::default(),
        }
    }

    pub fn recording(data: Vec<u8>) -> (Self, Rc<RefCell<Vec<Op>>>) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut d = Self::new(data);
        d.log = Some(log.clone());
        (d, log)
    }
}

impl Device for MemDevice {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        if self.faults.gone.get() {
            return Err(DeviceError::Gone);
        }
        check(off, buf.len(), self.size())?;
        buf.copy_from_slice(&self.data[off as usize..off as usize + buf.len()]);
        Ok(())
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        if self.faults.gone.get() {
            return Err(DeviceError::Gone);
        }
        check(off, buf.len(), self.size())?;
        if let Some(n) = self.faults.write_at.get() {
            if n == 0 {
                self.faults.write_at.set(None);
                return Err(DeviceError::Io);
            }
            self.faults.write_at.set(Some(n - 1));
        }
        self.data[off as usize..off as usize + buf.len()].copy_from_slice(buf);
        self.writes += 1;
        if let Some(l) = &self.log {
            l.borrow_mut().push(Op::Write(off, buf.to_vec()));
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        if self.faults.gone.get() {
            return Err(DeviceError::Gone);
        }
        if self.faults.flush.get() {
            return Err(DeviceError::Io);
        }
        self.flushes += 1;
        if let Some(l) = &self.log {
            l.borrow_mut().push(Op::Flush);
        }
        Ok(())
    }
}

impl Image for MemDevice {
    fn read_at(&self, off: u64, buf: &mut [u8]) {
        let end = (off as usize + buf.len()).min(self.data.len());
        let n = end.saturating_sub(off as usize);
        buf[..n].copy_from_slice(&self.data[off as usize..end]);
        buf[n..].fill(0);
    }
}

/// A disk that keeps only sectors that are not all zero: a volume of many GiB costs only
/// the bytes written that are not zero.
pub struct SparseDevice {
    pub size: u64,
    pub sectors: BTreeMap<u64, Box<[u8; SECTOR]>>,
}

impl SparseDevice {
    pub fn new(size: u64) -> Self {
        SparseDevice {
            size,
            sectors: BTreeMap::new(),
        }
    }
}

/// A slice compare (memcmp), fast even unoptimised.
fn all_zero(b: &[u8]) -> bool {
    b == [0u8; SECTOR].as_slice()
}

impl Device for SparseDevice {
    fn size(&self) -> u64 {
        self.size
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        check(off, buf.len(), self.size)?;
        Image::read_at(self, off, buf);
        Ok(())
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        check(off, buf.len(), self.size)?;
        for (i, s) in buf.as_chunks::<SECTOR>().0.iter().enumerate() {
            let n = off / SECTOR as u64 + i as u64;
            if all_zero(s) {
                self.sectors.remove(&n);
            } else {
                let mut b = Box::new([0u8; SECTOR]);
                b.copy_from_slice(s);
                self.sectors.insert(n, b);
            }
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        Ok(())
    }
}

impl Image for SparseDevice {
    fn read_at(&self, off: u64, buf: &mut [u8]) {
        // Callers of the oracle read any length; serve whole sectors around it.
        let first = off / SECTOR as u64;
        let last = (off + buf.len() as u64).div_ceil(SECTOR as u64);
        buf.fill(0);
        for (&n, s) in self.sectors.range(first..last) {
            let s_off = n * SECTOR as u64;
            let from = s_off.max(off);
            let to = (s_off + SECTOR as u64).min(off + buf.len() as u64);
            buf[(from - off) as usize..(to - off) as usize]
                .copy_from_slice(&s[(from - s_off) as usize..(to - s_off) as usize]);
        }
    }
}

/// A base image plus changed sectors: a cheap copy of a large disk.
pub struct Overlay<'a> {
    pub base: &'a [u8],
    pub changes: BTreeMap<u64, Vec<u8>>,
}

impl<'a> Overlay<'a> {
    pub fn new(base: &'a [u8]) -> Self {
        Overlay {
            base,
            changes: BTreeMap::new(),
        }
    }

    pub fn apply(&mut self, off: u64, data: &[u8]) {
        for (i, s) in data.as_chunks::<SECTOR>().0.iter().enumerate() {
            self.changes
                .insert(off / SECTOR as u64 + i as u64, s.to_vec());
        }
    }

    /// The image as a plain vector.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut v = self.base.to_vec();
        for (&n, s) in &self.changes {
            let o = n as usize * SECTOR;
            v[o..o + SECTOR].copy_from_slice(s);
        }
        v
    }
}

impl Image for Overlay<'_> {
    fn read_at(&self, off: u64, buf: &mut [u8]) {
        let end = (off as usize + buf.len()).min(self.base.len());
        let n = end.saturating_sub(off as usize);
        buf[..n].copy_from_slice(&self.base[off as usize..end]);
        buf[n..].fill(0);
        let first = off / SECTOR as u64;
        let last = (off + buf.len() as u64).div_ceil(SECTOR as u64);
        for (&s, d) in self.changes.range(first..last) {
            let s_off = s * SECTOR as u64;
            let from = s_off.max(off);
            let to = (s_off + SECTOR as u64).min(off + buf.len() as u64);
            buf[(from - off) as usize..(to - off) as usize]
                .copy_from_slice(&d[(from - s_off) as usize..(to - s_off) as usize]);
        }
    }
}

/// The image a power cut after `cut` operations leaves: every write before the last flush
/// in that prefix, then the later writes of the prefix that `keep` lets through, in order.
pub fn cut_image<'a>(
    base: &'a [u8],
    ops: &[Op],
    cut: usize,
    keep: &mut dyn FnMut() -> bool,
) -> Overlay<'a> {
    let prefix = &ops[..cut];
    let last_flush = prefix.iter().rposition(|o| matches!(o, Op::Flush));
    let mut img = Overlay::new(base);
    for (i, op) in prefix.iter().enumerate() {
        if let Op::Write(off, data) = op {
            let durable = last_flush.is_some_and(|f| i < f);
            if durable || keep() {
                img.apply(*off, data);
            }
        }
    }
    img
}

/// A small seeded generator (xorshift64*).
pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}
