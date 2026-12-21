//! Our own FAT32 writer, for recovery export (KuraFS Stage 6, step 6K-3).
//!
//! The recovery contract (`docs/superpowers/specs/2026-12-17-sumi-kura-stage6-recovery.md`,
//! "Export and partial recovery") lets `kura copy-out` write to a FAT32 disk that someone else
//! formatted. This crate is that writer: it opens an existing FAT32 volume over a [`Device`],
//! creates directories and files in it, and never formats anything.
//!
//! - [`Volume`]: open ([`Volume::open`], [`Volume::open_read_only`],
//!   [`Volume::open_trusting_first_fat`]), list and look up names,
//!   create directories and files, stream data into a file ([`FileWriter`]) and make it complete
//!   ([`Volume::finish`]), move it to another name ([`Volume::rename_file`]), remove it, read it
//!   back ([`FileReader`]), flush and close.
//! - [`name`]: what a FAT32 long name may hold ([`name::validate`]), and the mapping of any
//!   byte string to a valid name with a report of what changed ([`name::map`]).
//! - [`Timestamp`]: FAT's local date and time (1980 to 2107, two-second steps).
//!
//! # What is written, and in what order
//!
//! [`Volume::finish`] makes a file *complete*: its whole chain and its length are in its
//! entry. A file is *published* once it is complete and a flush has returned after its
//! `finish` ([`Volume::flush`], or the flush inside [`Volume::close`]). Renaming does not
//! publish: [`Volume::rename_file`] is how the export (6K-4) moves a complete staging file to
//! its final name, and the file is published under that name once a flush has returned after
//! the rename.
//!
//! Every change is ordered so that a cut at any point leaves a volume that a FAT checker
//! (`fsck_msdos`, `fsck.fat`, `chkdsk`) repairs without losing a published file, except a file
//! being renamed or removed at the cut (rule 5). A *barrier* below is: write the changed FAT
//! sectors to every FAT copy, the first copy first, then flush the device. The rules:
//!
//! 1. The first change after opening marks the volume dirty (clears the clean-shutdown bit in
//!    FAT entry 1 of every copy) and flushes, before the change's own checks: a first change
//!    that is then refused still leaves the mark. [`Volume::close`] sets it again, last, after
//!    every other write is flushed, and only when no [`FileWriter`] is still open (one dropped
//!    without [`Volume::finish`] or [`Volume::abort`] leaves an empty entry and lost clusters;
//!    `close` then answers [`Error::WritersOpen`] and leaves the mark). A cut volume therefore
//!    stays dirty, so checkers look at it and [`Volume::open`] refuses it.
//! 2. Clusters are only taken from the free ones (FAT value 0), and a new cluster is written
//!    (file data, a zeroed directory cluster, a new directory's `.` and `..`) **before** its
//!    FAT entry claims it. A FAT commit always flushes the device first, so the contents are
//!    durable before the chain that holds them.
//! 3. A directory entry is made to point at a chain only after a barrier: a file's entry is
//!    written when it is created with cluster 0 and size 0, and gets its first cluster and size
//!    only in [`Volume::finish`], after the whole chain is durable. A cut in the middle of a
//!    file leaves an empty entry and lost clusters, which a checker frees.
//! 4. A directory grows by one zeroed cluster: zeros, then the FAT link (a barrier), then the
//!    new entries. A cut leaves an extra empty cluster at most.
//! 5. Removal and renaming delete the old entries first and flush before the FAT frees the
//!    chain (removal) or the new entries are written (rename). A cut leaves lost clusters, never
//!    a cluster reachable from two names or a name pointing at a free cluster. So a file being
//!    renamed or removed at the cut can be lost (its clusters lost, no name left): the export
//!    moves each staging file to its final name by rename and covers that window with its own
//!    completion record (6K-4).
//! 6. A new name whose entries reach past the directory's end marker first zeroes, and
//!    flushes, every non-zero byte past that marker in the sectors its entries touch and in
//!    the slot just after them (slots past the end marker may hold old bytes). Then a name
//!    whose entries span two or more sectors is written in steps, each flushed: the run's
//!    slots as deleted placeholders in every sector before the last (front to back), then the
//!    last sector with the short entry, then the long-name sectors from back to front. A
//!    deletion that spans sectors goes front to back with a flush between sectors. So no cut
//!    leaves old bytes or an entry after the end marker exposed (shown as entries, or hidden
//!    and overwritten by the next writer) or long-name entries with no short entry after them
//!    (macOS's `fsck_msdos` crashes on those).
//! 7. The FSInfo free count and next-free hint are advisory and written at [`Volume::flush`]
//!    and [`Volume::close`]; a checker recomputes them after a cut.
//!
//! FAT copies that differ (from entry 2 on) make [`Volume::open`] refuse the volume.
//! `fsck_msdos -y` repairs only the first FAT, so [`Volume::open_trusting_first_fat`] takes the
//! first copy as the truth and rewrites the others from it, flushed, before its first change.
//!
//! Sector writes are assumed atomic (a torn sector is outside this model, as for every FAT
//! implementation). Rename is not atomic: an interrupted rename leaves the file as lost
//! clusters, which is why the export keeps its own completion record (6K-4).
//!
//! Nothing read from the device makes this crate panic: every failure is an [`Error`].
#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        unsafe_code
    )
)]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod bpb;
mod dir;
mod fat;
pub mod name;
mod time;
mod volume;

pub use bpb::Info;
pub use dir::Entry;
pub use name::NameFault;
pub use time::{Fidelity, FileTimes, Timestamp};
pub use volume::{Dir, FileReader, FileWriter, Volume};

/// The device unit: every offset and length given to a [`Device`] is a multiple of this.
pub const SECTOR: usize = 512;

/// The largest file FAT32 can hold, 4 GiB − 1 byte. A longer file is refused, never truncated.
pub const MAX_FILE_SIZE: u64 = 0xFFFF_FFFF;

/// The longest name, in UTF-16 code units.
pub const MAX_NAME_UNITS: usize = 255;

/// Why a device call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceError {
    /// The device reported an error.
    Io,
    /// The device is gone (removed, powered off).
    Gone,
    /// The range reaches past the end.
    OutOfRange,
    /// The offset or the length is not a multiple of [`SECTOR`].
    Unaligned,
}

/// A block device holding one FAT32 volume from byte 0. `off` and `buf.len()` are always
/// multiples of [`SECTOR`]. The same shape as `sumi_kurafs::disk::Disk`, so the export engine
/// adapts one to the other in a few lines.
pub trait Device {
    /// Ask an identity-guarded device to verify its current medium
    /// without writing. Ordinary devices have no admission to recheck.
    fn revalidate(&mut self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// The size in bytes.
    fn size(&self) -> u64;
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError>;
    /// A write may sit in a volatile cache until [`Device::flush`].
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError>;
    /// Makes every earlier write durable.
    fn flush(&mut self) -> Result<(), DeviceError>;
    /// The medium generation the device's driver reports, if it reports one (KuraFS 6K-1b,
    /// invariant D17: a value that changes when the medium does, constant for the life of
    /// one connection). `None` for a device that has none: memory, images, test devices.
    fn generation(&self) -> Option<u64> {
        None
    }
}

impl<D: Device + ?Sized> Device for &mut D {
    fn revalidate(&mut self) -> Result<(), DeviceError> {
        (**self).revalidate()
    }

    fn size(&self) -> u64 {
        (**self).size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        (**self).read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        (**self).write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        (**self).flush()
    }
    fn generation(&self) -> Option<u64> {
        (**self).generation()
    }
}

/// What is wrong with the boot sector (the BIOS parameter block).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BpbFault {
    /// No 0x55 0xAA at the end of sector 0, or no jump instruction at its start.
    Signature,
    /// Bytes per sector is not 512, 1024, 2048 or 4096.
    SectorSize,
    /// Sectors per cluster is not a power of two, or a cluster is over 64 KiB.
    ClusterSize,
    /// No reserved sectors, or the FAT count is 0 or over 4.
    Layout,
    /// The FATs are too small for the clusters, or the regions do not fit the volume.
    FatSize,
    /// The volume is larger than the device.
    DeviceTooSmall,
    /// The root directory's cluster is outside the volume.
    RootCluster,
    /// A FAT32 version other than 0.0.
    Version,
    /// No FSInfo sector, or its signatures are wrong.
    FsInfo,
    /// FAT entry 0 does not carry the media byte.
    Media,
}

/// Why a volume needs a FAT checker before this crate writes to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckReason {
    /// The clean-shutdown bit is clear: the volume was not closed cleanly.
    Dirty,
    /// The hard-error bit is clear: a driver saw disk errors.
    HardErrors,
    /// The FAT copies differ.
    FatMismatch,
}

/// Why a call failed.
///
/// A call that fails with [`Error::Device`] or [`Error::Corrupt`] may have written part of its
/// change; the volume then refuses every later change. A change refused with any other error
/// writes no file data, no directory entry and no FAT entry of its own. The only writes it may
/// make come before its checks, and only when it is the first change after opening: the dirty
/// mark (rule 1 above) and, on a volume opened with [`Volume::open_trusting_first_fat`], the
/// rewrite of the other FAT copies from the first. [`Volume::finish`] is the one exception: a
/// finish refused with [`Error::NoSpace`] or [`Error::Stale`] drops its file (entry and
/// clusters), so that nothing of the file is left. [`Volume::close`] answering
/// [`Error::WritersOpen`] has flushed every change and left the volume dirty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The device failed. The volume refuses further changes ([`Error::Failed`]).
    Device(DeviceError),
    /// The boot sector is not a valid FAT boot sector.
    BadBpb(BpbFault),
    /// A valid FAT volume, but FAT12 or FAT16: decided by the cluster count, and by the
    /// FAT12/16 boot-sector fields (16-bit FAT size or root entry count) being set.
    NotFat32,
    /// A FAT32 feature this writer does not handle (FAT mirroring turned off).
    Unsupported,
    /// The volume must be checked and repaired first.
    NeedsCheck(CheckReason),
    /// Opened with [`Volume::open_read_only`] or inside a bounded
    /// directory inspection ([`Volume::limit_directory_entries`]).
    ReadOnly,
    /// An earlier device error or corruption stopped this volume's changes.
    Failed,
    /// Not enough free clusters. The refused call wrote none of its data or entries (see
    /// [`Error`]); a refused [`Volume::finish`] dropped its file.
    NoSpace,
    /// The file would pass [`MAX_FILE_SIZE`]. The refused call wrote none of its data (see
    /// [`Error`]).
    FileTooLarge,
    /// The name is over [`MAX_NAME_UNITS`] UTF-16 units.
    NameTooLong,
    /// The name cannot be a FAT32 long name (see [`name::validate`]).
    InvalidName(NameFault),
    /// The name (compared without case, long and short names alike) is taken.
    Exists,
    /// No such name.
    NotFound,
    /// The entry is a directory where a file was asked for.
    IsDir,
    /// The entry is a file where a directory was asked for.
    NotDir,
    /// The directory holds the most entries FAT allows (65 536 slots).
    DirectoryFull,
    /// Listing or looking up an existing directory would exceed the
    /// caller's optional [`Volume::limit_directory_entries`] bound.
    DirectoryLimit,
    /// The writer's directory entry changed underneath it (removed or renamed, or another
    /// entry took its slot).
    Stale,
    /// [`Volume::close`] found a [`FileWriter`] never given to [`Volume::finish`] or
    /// [`Volume::abort`]: every change is flushed, but the volume is left dirty, because the
    /// writer's empty entry and clusters are lost until a checker frees them.
    WritersOpen,
    /// The on-disk structures are inconsistent (a bad cluster chain, a loop).
    Corrupt(&'static str),
}

impl From<DeviceError> for Error {
    fn from(e: DeviceError) -> Self {
        Error::Device(e)
    }
}

/// Little-endian reads and writes that never panic: out of range reads give 0 and writes are
/// dropped. Every caller passes offsets inside fixed-size records.
pub(crate) mod le {
    pub fn u16(b: &[u8], off: usize) -> u16 {
        match b.get(off..off + 2) {
            Some(&[a, c]) => u16::from_le_bytes([a, c]),
            _ => 0,
        }
    }
    pub fn u32(b: &[u8], off: usize) -> u32 {
        match b.get(off..off + 4) {
            Some(&[a, c, d, e]) => u32::from_le_bytes([a, c, d, e]),
            _ => 0,
        }
    }
    pub fn put16(b: &mut [u8], off: usize, v: u16) {
        if let Some(s) = b.get_mut(off..off + 2) {
            s.copy_from_slice(&v.to_le_bytes());
        }
    }
    pub fn put32(b: &mut [u8], off: usize, v: u32) {
        if let Some(s) = b.get_mut(off..off + 4) {
            s.copy_from_slice(&v.to_le_bytes());
        }
    }
}
