//! A disk that loses power (spec §16), for the host tests and xtask.
//!
//! Writes go to a volatile cache; [`Disk::flush`] makes the cache durable. [`SimDisk::power_cut`]
//! gives the disk the machine would find after the power failed at this moment: the durable
//! bytes plus a random subset of the cached writes, each whole or torn per 512-byte sector, in
//! random order.

use crate::SECTOR;
use crate::disk::{Disk, DiskError, check};
use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;

/// xorshift64*: a small, fast, seedable generator (not for secrets).
pub struct Rng(u64);

impl Rng {
    /// A generator from `seed` (0 works: it is replaced by a fixed non-zero state).
    pub fn new(seed: u64) -> Self {
        Rng(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number below `n` (0 when `n` is 0); slightly biased, which tests do not mind.
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next_u64() % n }
    }

    pub fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            for (dst, src) in chunk.iter_mut().zip(bytes) {
                *dst = src;
            }
        }
    }
}

/// Successful I/O in issue order, with replies supplied by the test at the client boundary.
/// Opt in for short replays only. Neither the guest nor long-running soak tests copy writes.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Write { off: u64, bytes: Vec<u8> },
    Flush,
    Acknowledged(u64),
}

/// Requests at the physical disk boundary, including failed attempts. Separate
/// from Step so replay never turns a refused operation into a successful one.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Attempt {
    Read(u64, usize),
    Write(u64, usize),
    Flush,
}

/// An in-memory disk with a volatile write cache.
pub struct SimDisk {
    durable: Vec<u8>,
    /// Writes since the last flush, in the order they were made.
    cache: Vec<(usize, Vec<u8>)>,
    writes: u64,
    #[cfg(test)]
    trace: Option<Vec<Step>>,
    #[cfg(test)]
    reads: Vec<u64>,
    #[cfg(test)]
    attempts: Option<Vec<Attempt>>,
    #[cfg(test)]
    pub(crate) lose_next_write_at: Option<u64>,
    /// The number of writes after which the disk is gone, once armed.
    cut_at: Option<u64>,
    gone: bool,
    /// Sectors (byte offsets) whose reads fail with [`DiskError::Io`] until they are written:
    /// a bad spot the disk remaps on the next write. Empty unless a test sets it.
    bad: BTreeSet<u64>,
    /// Sectors (byte offsets) whose writes fail with [`DiskError::Io`] (nothing is written)
    /// until the test calls `SimDisk::heal_writes`. Empty outside tests.
    deaf: BTreeSet<u64>,
    /// Flushes to let through before the next one fails with [`DiskError::Io`] (its writes stay
    /// cached, for a later flush). `None` unless a test sets it.
    flush_fails_after: Option<u64>,
}

impl SimDisk {
    /// A disk of `size` zero bytes.
    pub fn new(size: u64) -> Self {
        Self::from_image(vec![0; usize::try_from(size).unwrap_or(0)])
    }

    /// A disk holding `image`, all of it durable.
    pub fn from_image(image: Vec<u8>) -> Self {
        SimDisk {
            durable: image,
            cache: Vec::new(),
            writes: 0,
            #[cfg(test)]
            trace: None,
            #[cfg(test)]
            reads: Vec::new(),
            #[cfg(test)]
            attempts: None,
            #[cfg(test)]
            lose_next_write_at: None,
            cut_at: None,
            gone: false,
            bad: BTreeSet::new(),
            deaf: BTreeSet::new(),
            flush_fails_after: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn start_attempts(&mut self) {
        assert!(self.attempts.is_none());
        self.attempts = Some(Vec::new());
    }

    #[cfg(test)]
    pub(crate) fn take_attempts(&mut self) -> Vec<Attempt> {
        self.attempts.take().unwrap()
    }

    /// Keep the attachment observed, but carry no cache, faults or successful
    /// replay across devices. Return the original for independent inspection.
    #[cfg(test)]
    pub(crate) fn replace_device(&mut self, image: Vec<u8>) -> Self {
        let mut next = Self::from_image(image);
        next.attempts = self.attempts.take();
        core::mem::replace(self, next)
    }

    #[cfg(test)]
    pub(crate) fn start_trace(&mut self) {
        assert!(
            self.cache.is_empty(),
            "replay must start at a durable image"
        );
        assert!(self.trace.is_none());
        self.reads.clear();
        self.trace = Some(Vec::new());
    }
    #[cfg(test)]
    pub(crate) fn take_read_offsets(&mut self) -> Vec<u64> {
        core::mem::take(&mut self.reads)
    }

    #[cfg(test)]
    pub(crate) fn acknowledge(&mut self, commit: u64) {
        self.trace
            .as_mut()
            .unwrap()
            .push(Step::Acknowledged(commit));
    }

    #[cfg(test)]
    pub(crate) fn take_trace(&mut self) -> Vec<Step> {
        self.trace.take().unwrap()
    }

    /// Apply a recorded prefix to another disk. The reply is an observation, never a flush.
    #[cfg(test)]
    pub(crate) fn replay(&mut self, step: &Step) {
        match step {
            Step::Write { off, bytes } => self.write(*off, bytes).unwrap(),
            Step::Flush => self.flush().unwrap(),
            Step::Acknowledged(_) => {}
        }
    }

    /// Enumerate small torn writes independently of the seeded cache reordering model.
    #[cfg(test)]
    pub(crate) fn cut_single_write(&self, sectors: u64) -> SimDisk {
        let [(at, bytes)] = self.cache.as_slice() else {
            panic!("expected exactly one cached write");
        };
        assert!(bytes.len() <= 64 * SECTOR);
        let mut disk = Self::from_image(self.durable.clone());
        for (i, sector) in bytes.as_chunks::<SECTOR>().0.iter().enumerate() {
            if sectors & (1 << i) != 0 {
                let start = at + i * SECTOR;
                disk.durable[start..start + SECTOR].copy_from_slice(sector);
            }
        }
        disk
    }

    /// The durable bytes (what a power cut right now keeps for sure).
    pub fn image(&self) -> &[u8] {
        &self.durable
    }

    /// How many writes the disk has accepted.
    pub fn writes(&self) -> u64 {
        self.writes
    }

    /// After `writes` more writes, the next write and every later call fail with
    /// [`DiskError::Gone`].
    pub fn arm_cut_after(&mut self, writes: u64) {
        self.cut_at = Some(self.writes.saturating_add(writes));
    }

    /// The disk after a power cut now: the durable image plus a random subset of the cached
    /// writes, each whole or torn per sector, applied in random order. Its cache is empty and
    /// it is not armed.
    pub fn power_cut(&self, rng: &mut Rng) -> SimDisk {
        let mut image = self.durable.clone();
        let mut order: Vec<usize> = (0..self.cache.len()).collect();
        for i in (1..order.len()).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            order.swap(i, j);
        }
        for index in order {
            let Some((off, data)) = self.cache.get(index) else {
                continue;
            };
            // A quarter of the writes never arrive, a quarter arrive torn, the rest whole.
            let mode = rng.below(4);
            if mode == 0 {
                continue;
            }
            for (n, sector) in data.chunks(SECTOR).enumerate() {
                if mode == 3 && rng.below(2) == 0 {
                    continue;
                }
                let at = off + n * SECTOR;
                if let Some(dst) = image.get_mut(at..at + sector.len()) {
                    dst.copy_from_slice(sector);
                }
            }
        }
        SimDisk::from_image(image)
    }

    /// XORs `xor` into the bytes at `off` (as the disk would show them): a flipped bit or a
    /// smashed block for the tests. Bytes past the end are ignored.
    pub fn corrupt(&mut self, off: u64, xor: &[u8]) {
        let Ok(off) = usize::try_from(off) else {
            return;
        };
        for (i, x) in xor.iter().enumerate() {
            let Some(at) = off.checked_add(i) else { return };
            if let Some(b) = self.durable.get_mut(at) {
                *b ^= x;
            }
        }
        // The cached bytes override the durable ones, so they take the flip too.
        for (start, data) in &mut self.cache {
            for (i, x) in xor.iter().enumerate() {
                let Some(at) = off.checked_add(i) else { return };
                if let Some(b) = at.checked_sub(*start).and_then(|k| data.get_mut(k)) {
                    *b ^= x;
                }
            }
        }
    }

    /// Tests: every read that touches a sector of `off..off + len` fails with
    /// [`DiskError::Io`] until a write covers that sector.
    #[cfg(test)]
    pub fn fail_reads(&mut self, off: u64, len: u64) {
        let first = off / SECTOR as u64;
        let end = off.saturating_add(len).div_ceil(SECTOR as u64);
        self.bad
            .extend((first..end).map(|s| s.saturating_mul(SECTOR as u64)));
    }

    /// Tests: every write that touches a sector of `off..off + len` fails with
    /// [`DiskError::Io`], writing nothing, until [`SimDisk::heal_writes`] (the write twin of
    /// [`SimDisk::fail_reads`]).
    #[cfg(test)]
    pub fn fail_writes(&mut self, off: u64, len: u64) {
        let first = off / SECTOR as u64;
        let end = off.saturating_add(len).div_ceil(SECTOR as u64);
        self.deaf
            .extend((first..end).map(|s| s.saturating_mul(SECTOR as u64)));
    }

    /// Tests: writes go through again everywhere.
    #[cfg(test)]
    pub fn heal_writes(&mut self) {
        self.deaf.clear();
    }

    /// Tests: lets `flushes` more flushes through; the next one fails with [`DiskError::Io`]
    /// and keeps its writes cached (a later flush makes them durable); later ones work.
    #[cfg(test)]
    pub fn fail_flush_after(&mut self, flushes: u64) {
        self.flush_fails_after = Some(flushes);
    }

    /// The sectors `at..at + len` touches.
    fn sectors(at: usize, len: usize) -> core::ops::Range<u64> {
        let first = (at / SECTOR) as u64 * SECTOR as u64;
        first..at.saturating_add(len) as u64
    }

    fn range(&self, off: u64, len: usize) -> Result<usize, DiskError> {
        if self.gone {
            return Err(DiskError::Gone);
        }
        check(off, len, self.size())?;
        usize::try_from(off).map_err(|_| DiskError::OutOfRange)
    }
}

impl Disk for SimDisk {
    fn size(&self) -> u64 {
        self.durable.len() as u64
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        #[cfg(test)]
        if let Some(attempts) = &mut self.attempts {
            attempts.push(Attempt::Read(off, buf.len()));
        }
        #[cfg(test)]
        if self.trace.is_some() {
            self.reads.push(off);
        }
        let at = self.range(off, buf.len())?;
        if !self.bad.is_empty()
            && self
                .bad
                .range(Self::sectors(at, buf.len()))
                .next()
                .is_some()
        {
            return Err(DiskError::Io);
        }
        let src = self
            .durable
            .get(at..at + buf.len())
            .ok_or(DiskError::OutOfRange)?;
        buf.copy_from_slice(src);
        for (start, data) in &self.cache {
            let lo = at.max(*start);
            let hi = (at + buf.len()).min(start + data.len());
            if lo >= hi {
                continue;
            }
            if let (Some(dst), Some(src)) = (
                buf.get_mut(lo - at..hi - at),
                data.get(lo - start..hi - start),
            ) {
                dst.copy_from_slice(src);
            }
        }
        Ok(())
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        #[cfg(test)]
        if let Some(attempts) = &mut self.attempts {
            attempts.push(Attempt::Write(off, buf.len()));
        }
        let at = self.range(off, buf.len())?;
        if self.cut_at.is_some_and(|k| self.writes >= k) {
            self.gone = true;
            return Err(DiskError::Gone);
        }
        if !self.deaf.is_empty()
            && self
                .deaf
                .range(Self::sectors(at, buf.len()))
                .next()
                .is_some()
        {
            return Err(DiskError::Io);
        }
        #[cfg(test)]
        if self.lose_next_write_at == Some(off) {
            // A lying device acknowledges the write without changing any
            // bytes. Keep the attempt visible, but never replay the data.
            self.lose_next_write_at = None;
            self.writes += 1;
            return Ok(());
        }
        #[cfg(test)]
        if let Some(trace) = &mut self.trace {
            trace.push(Step::Write {
                off,
                bytes: buf.to_vec(),
            });
        }
        self.writes += 1;
        if !self.bad.is_empty() {
            let hit: Vec<u64> = self
                .bad
                .range(Self::sectors(at, buf.len()))
                .copied()
                .collect();
            for s in hit {
                self.bad.remove(&s);
            }
        }
        self.cache.push((at, buf.to_vec()));
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        #[cfg(test)]
        if let Some(attempts) = &mut self.attempts {
            attempts.push(Attempt::Flush);
        }
        if self.gone {
            return Err(DiskError::Gone);
        }
        match self.flush_fails_after {
            Some(0) => {
                self.flush_fails_after = None;
                return Err(DiskError::Io);
            }
            Some(k) => self.flush_fails_after = Some(k - 1),
            None => {}
        }
        #[cfg(test)]
        if let Some(trace) = &mut self.trace {
            trace.push(Step::Flush);
        }
        for (start, data) in core::mem::take(&mut self.cache) {
            if let Some(dst) = self.durable.get_mut(start..start + data.len()) {
                dst.copy_from_slice(&data);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod instrumentation {
    use super::*;
    const N: u64 = SECTOR as u64;

    #[test]
    fn refused_requests_are_visible_but_never_replayed() {
        let mut disk = SimDisk::new(4 * N);
        disk.start_trace();
        disk.start_attempts();
        disk.fail_writes(N, N);
        disk.fail_reads(0, N);
        let mut buf = [0; SECTOR];
        assert_eq!(disk.read(0, &mut buf), Err(DiskError::Io));
        disk.read(2 * N, &mut buf).unwrap();
        assert_eq!(disk.write(N, &buf), Err(DiskError::Io));
        disk.fail_flush_after(0);
        assert_eq!(disk.flush(), Err(DiskError::Io));
        assert!(disk.take_trace().is_empty());
        assert_eq!(
            disk.take_attempts(),
            vec![
                Attempt::Read(0, SECTOR),
                Attempt::Read(2 * N, SECTOR),
                Attempt::Write(N, SECTOR),
                Attempt::Flush,
            ]
        );
    }

    #[test]
    fn replacement_does_not_inherit_pending_writes_or_faults() {
        let mut disk = SimDisk::new(N);
        disk.write(0, &[1; SECTOR]).unwrap();
        disk.arm_cut_after(0);
        disk.start_attempts();
        assert_eq!(disk.write(0, &[2; SECTOR]), Err(DiskError::Gone));
        let old = disk.replace_device(vec![3; SECTOR]);
        disk.flush().unwrap();
        assert_eq!(disk.image(), &[3; SECTOR]);
        assert_eq!(old.image(), &[0; SECTOR]);
        assert_eq!(old.cut_single_write(1).image(), &[1; SECTOR]);
        assert_eq!(
            disk.take_attempts(),
            vec![Attempt::Write(0, SECTOR), Attempt::Flush]
        );
        disk.write(0, &[4; SECTOR]).unwrap();
    }

    #[test]
    fn failed_flush_then_second_cut_preserves_only_selected_sectors() {
        let mut disk = SimDisk::new(2 * N);
        for (byte, mask) in [(1, 1), (2, 2)] {
            disk.write(0, &[byte; 2 * SECTOR]).unwrap();
            disk.fail_flush_after(0);
            assert_eq!(disk.flush(), Err(DiskError::Io));
            disk = disk.cut_single_write(mask);
            assert_eq!(&disk.image()[..SECTOR], &[1; SECTOR]);
            assert_eq!(
                &disk.image()[SECTOR..],
                &[if byte == 1 { 0 } else { 2 }; SECTOR]
            );
        }
    }
}
