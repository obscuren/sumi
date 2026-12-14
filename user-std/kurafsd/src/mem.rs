//! The memory disk of the no-pool fallback (plan "The no-pool fallback", rulings R49 and R64):
//! a [`Disk`] over a mapped fill-on-touch memory object, whose pages are taken (and charged to
//! `kurafsd`'s job) as the pool first writes them. What it holds is lost at every start.

use sumi_kurafs::{Disk, DiskError, SECTOR};
use sumi_proto::{NO_SPACE, Status, from_error};
use sumi_rt::{MAP_WRITE, handle_close, vm, vmo_create_on_touch};

/// A disk in memory, `len` bytes mapped at `base` for as long as the process lives.
pub struct MemDisk {
    base: *mut u8,
    len: usize,
}

impl MemDisk {
    /// A memory disk of `bytes` (a multiple of [`SECTOR`]), reading as zeros. `NO_SPACE` if
    /// the object or its mapping cannot be had.
    pub fn new(bytes: u64) -> Result<MemDisk, Status> {
        let len = usize::try_from(bytes).map_err(|_| NO_SPACE)?;
        if !bytes.is_multiple_of(SECTOR as u64) {
            return Err(from_error(sumi_rt::Error::Invalid));
        }
        let vmo = vmo_create_on_touch(bytes).map_err(|_| NO_SPACE)?;
        let mapped = vm::map_anywhere(vmo, bytes, MAP_WRITE);
        // The mapping holds the object.
        let _ = handle_close(vmo);
        let base = mapped.map_err(|_| NO_SPACE)?;
        Ok(MemDisk {
            base: base as *mut u8,
            len,
        })
    }

    /// The bytes `off .. off + len`, checked: aligned first, then in range.
    fn range(&self, off: u64, len: usize) -> Result<usize, DiskError> {
        let sector = SECTOR as u64;
        if !off.is_multiple_of(sector) || !(len as u64).is_multiple_of(sector) {
            return Err(DiskError::Unaligned);
        }
        let start = usize::try_from(off).map_err(|_| DiskError::OutOfRange)?;
        match start.checked_add(len) {
            Some(end) if end <= self.len => Ok(start),
            _ => Err(DiskError::OutOfRange),
        }
    }
}

impl Disk for MemDisk {
    fn size(&self) -> u64 {
        self.len as u64
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let start = self.range(off, buf.len())?;
        // SAFETY: `start .. start + buf.len()` lies inside the mapping (checked by `range`),
        // which lives as long as the process and which nothing else touches.
        unsafe {
            core::ptr::copy_nonoverlapping(self.base.add(start), buf.as_mut_ptr(), buf.len());
        }
        Ok(())
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        let start = self.range(off, buf.len())?;
        // SAFETY: as in `read`; the mapping is writable.
        unsafe {
            core::ptr::copy_nonoverlapping(buf.as_ptr(), self.base.add(start), buf.len());
        }
        Ok(())
    }

    /// Memory is as durable as it gets.
    fn flush(&mut self) -> Result<(), DiskError> {
        Ok(())
    }
}
