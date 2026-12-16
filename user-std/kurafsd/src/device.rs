//! The server and its single scoped recovery writer share the driver's
//! transfer object. Serialize one bounded Disk request, never a transaction.
//! Only the original handle may write, even if a reader bypasses Store.
use crate::blk::{BlkDisk, Channel};
use std::sync::{Arc, Mutex};
use sumi_kurafs::{Disk, DiskError, Partition};

type Backend = Partition<BlkDisk<Channel>>;
pub struct Device {
    raw: Arc<Mutex<Backend>>,
    bytes: u64,
    writer: bool,
}
impl Device {
    pub fn new(raw: Backend) -> Self {
        Self {
            bytes: raw.size(),
            raw: Arc::new(Mutex::new(raw)),
            writer: true,
        }
    }
}
impl Clone for Device {
    fn clone(&self) -> Self {
        Self {
            raw: self.raw.clone(),
            bytes: self.bytes,
            writer: false,
        }
    }
}
impl Disk for Device {
    fn size(&self) -> u64 {
        self.bytes
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.raw.lock().map_err(|_| DiskError::Gone)?.read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        if !self.writer {
            return Err(DiskError::Io);
        }
        self.raw
            .lock()
            .map_err(|_| DiskError::Gone)?
            .write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        if !self.writer {
            return Err(DiskError::Io);
        }
        self.raw.lock().map_err(|_| DiskError::Gone)?.flush()
    }
}
