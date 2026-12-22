//! The [`Disk`] trait and [`Partition`].

use crate::SECTOR;

/// Why a disk call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskError {
    /// The device reported an error.
    Io,
    /// The device is gone (power cut, unplugged).
    Gone,
    /// The range reaches past the end.
    OutOfRange,
    /// The offset or the length is not a multiple of [`SECTOR`].
    Unaligned,
}

/// A block device. `off` and `buf.len()` are multiples of [`SECTOR`], else [`DiskError::Unaligned`].
pub trait Disk {
    /// Ask an identity-guarded device to verify its current medium
    /// without writing. Ordinary disks have no admission to recheck.
    fn revalidate(&mut self) -> Result<(), DiskError> {
        Ok(())
    }

    /// The size in bytes.
    fn size(&self) -> u64;
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError>;
    /// A write may sit in a volatile cache until [`Disk::flush`].
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError>;
    /// Makes every earlier write durable.
    fn flush(&mut self) -> Result<(), DiskError>;
}

/// A borrowed disk is a disk: a pool can be opened on a disk its owner keeps (the tests open
/// every kept root of one image this way, without copying it).
impl<D: Disk + ?Sized> Disk for &mut D {
    fn revalidate(&mut self) -> Result<(), DiskError> {
        (**self).revalidate()
    }

    fn size(&self) -> u64 {
        (**self).size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        (**self).read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        (**self).write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        (**self).flush()
    }
}

/// Checks a range against a disk of `size` bytes: aligned first, then in range.
pub(crate) fn check(off: u64, len: usize, size: u64) -> Result<(), DiskError> {
    let len = len as u64;
    let sector = SECTOR as u64;
    if !off.is_multiple_of(sector) || !len.is_multiple_of(sector) {
        return Err(DiskError::Unaligned);
    }
    match off.checked_add(len) {
        Some(end) if end <= size => Ok(()),
        _ => Err(DiskError::OutOfRange),
    }
}

/// A byte range of a disk, itself a [`Disk`].
pub struct Partition<D: Disk> {
    disk: D,
    start: u64,
    len: u64,
}

/// A partition of a shared disk is shared too: `kurafsd`'s rescue mode keeps a second handle
/// to its read-only pool's partition for the read-only rewind preview (KuraFS 6J-7).
impl<D: Disk + Clone> Clone for Partition<D> {
    fn clone(&self) -> Self {
        Partition {
            disk: self.disk.clone(),
            start: self.start,
            len: self.len,
        }
    }
}

impl<D: Disk> Partition<D> {
    /// The `len` bytes of `disk` from `start`; both multiples of [`SECTOR`], inside the disk.
    pub fn new(disk: D, start: u64, len: u64) -> Result<Self, DiskError> {
        let sector = SECTOR as u64;
        if !start.is_multiple_of(sector) || !len.is_multiple_of(sector) {
            return Err(DiskError::Unaligned);
        }
        match start.checked_add(len) {
            Some(end) if end <= disk.size() => Ok(Partition { disk, start, len }),
            _ => Err(DiskError::OutOfRange),
        }
    }

    /// Start in bytes on the parent. Recovery compares the admitted
    /// range with the freshly verified GPT before switching access.
    pub fn start(&self) -> u64 {
        self.start
    }

    /// The disk underneath.
    pub fn into_inner(self) -> D {
        self.disk
    }

    // `check` has made sure `off + buf.len() <= len`, and `start + len <= disk.size()`.
    fn map(&self, off: u64, len: usize) -> Result<u64, DiskError> {
        check(off, len, self.len)?;
        self.start.checked_add(off).ok_or(DiskError::OutOfRange)
    }
}

impl<D: Disk> Disk for Partition<D> {
    fn revalidate(&mut self) -> Result<(), DiskError> {
        self.disk.revalidate()
    }

    fn size(&self) -> u64 {
        self.len
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let at = self.map(off, buf.len())?;
        self.disk.read(at, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        let at = self.map(off, buf.len())?;
        self.disk.write(at, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.flush()
    }
}
