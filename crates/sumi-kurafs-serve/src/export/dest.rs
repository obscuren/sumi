//! The export disk, as the engine sees it ([`Destination`]).
//!
//! The trait is what the engine needs from any destination format: names (map, fold, check),
//! directories, staged files written in order and made complete, a readback through the same
//! open volume (a second open of the export disk is refused: `sumi-blk` admits one writer
//! alone, 6J-5), rename, removal, flush and close.
//!
//! [`super::FatDestination`] implements it over `sumi-fat`. **KuraFS is a gap**: the spec lets
//! `kura copy-out` target a distinct writable KuraFS disk, but a second pool opened writable in
//! recovery needs its own engine instance, commit policy and admission (6K-5), and "retain
//! representable attributes under explicit destination authority" needs an owner decision on
//! which owner and mode exported files take there. Until then only FAT32 is built; a KuraFS
//! destination would implement this trait with [`Fidelity`] keeping owner, mode and exact
//! times, and the engine needs no change for it.

use alloc::string::String;
use alloc::vec::Vec;

/// An entry of a destination directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestEntry {
    /// The name as stored (FAT: the long name, else the short one).
    pub name: String,
    /// Another name the same entry answers to (FAT: its short 8.3 name), which a new name
    /// must not take either.
    pub alias: Option<String>,
    pub is_dir: bool,
    pub len: u64,
}

/// Why a destination call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DestFault {
    /// Not enough free space; the call wrote nothing of its own.
    NoSpace,
    /// Over the largest file the format holds.
    TooLarge,
    /// The name is taken.
    Exists,
    NotFound,
    /// Not a valid name for this destination.
    Name,
    IsDir,
    NotDir,
    /// The directory holds the most entries the format allows.
    DirectoryFull,
    /// The writer's entry changed underneath it.
    Stale,
    /// The disk failed or is gone: every later change is refused.
    Lost,
    /// What was read does not add up: a file whose clusters do not cover its length, a
    /// directory that does not read. The entry is unreadable, and nothing else follows for
    /// a read; but the disk now refuses every change ([`Destination::damaged`]), so
    /// [`super::execute`] stops at its next change ([`super::Stop::DestinationDamaged`]).
    Damaged,
    /// The volume is open read-only.
    ReadOnly,
    /// The volume was closed with a writer still open (a bug in the engine if ever seen).
    WritersOpen,
}

impl DestFault {
    /// The fault ends the job: nothing more can be written or trusted on this disk.
    pub fn stops_job(&self) -> bool {
        matches!(
            self,
            DestFault::Lost | DestFault::ReadOnly | DestFault::WritersOpen
        )
    }

    /// The fault ends every write of the job: it stops the job, or a read found damage
    /// (reads and validation still go on; writes do not).
    pub fn ends_writing(&self) -> bool {
        self.stops_job() || *self == DestFault::Damaged
    }
}

/// What a destination keeps of a file, for the metadata-loss report and the planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fidelity {
    /// The owner (uid, gid) is kept.
    pub owner: bool,
    /// Permission bits are kept.
    pub mode: bool,
    /// Modification times are kept in steps of this many nanoseconds (FAT: 2 s).
    pub time_step_ns: u64,
    /// Times are local time, not UTC (FAT), within a limited range.
    pub local_time: bool,
    /// The largest file, in bytes (FAT32: 4 GiB − 1).
    pub max_file: u64,
    /// The most UTF-16 units (or bytes) in a name.
    pub max_name: usize,
}

/// The export disk (module docs). Every call that changes the disk either does its whole
/// change or, on [`DestFault::NoSpace`] and [`DestFault::TooLarge`], none of its own.
pub trait Destination {
    /// A directory handle.
    type Dir: Copy + PartialEq + core::fmt::Debug;
    /// A file being written. Never logged: FAT's prints its data buffer.
    type Writer;

    fn fidelity(&self) -> Fidelity;
    fn root(&self) -> Self::Dir;
    /// A valid name made from any source name (bytes), and what changed
    /// (`sumi_fat::name::change` bits; 0 when nothing).
    fn map_name(&self, raw: &[u8]) -> (String, u8);
    /// Whether `name` is a valid name here, unchanged.
    fn valid(&self, name: &str) -> bool;
    /// The key two names share when the destination takes them for the same name.
    fn fold(&self, name: &str) -> String;
    /// Whether a read found damage ([`DestFault::Damaged`]): every change is refused from
    /// then on (FAT: `sumi-fat` stops writing to a volume it found inconsistent, since its
    /// free clusters may not be free), so [`super::execute`] writes nothing to it.
    fn damaged(&self) -> bool;
    /// Whether every change is refused: a destination opened only for restart validation
    /// ([`super::check`]). [`super::execute`] writes nothing to one.
    fn read_only(&self) -> bool;
    /// The bytes of space a file of `len` bytes takes.
    fn bytes_for(&self, len: u64) -> u64;
    /// Free space in bytes.
    fn free_bytes(&self) -> u64;
    /// Whether a file of `len` bytes can be written now ([`DestFault::TooLarge`],
    /// [`DestFault::NoSpace`]); called before every staging file is made.
    fn check_fits(&self, len: u64) -> Result<(), DestFault>;

    fn list(&mut self, dir: Self::Dir) -> Result<Vec<DestEntry>, DestFault>;
    /// The entry `name` answers to in `dir` (by its name or its alias, as the destination
    /// compares names).
    fn lookup(&mut self, dir: Self::Dir, name: &str) -> Result<Option<DestEntry>, DestFault>;
    fn open_dir(&mut self, dir: Self::Dir, name: &str) -> Result<Self::Dir, DestFault>;
    fn create_dir(
        &mut self,
        dir: Self::Dir,
        name: &str,
        mtime_ns: u64,
    ) -> Result<Self::Dir, DestFault>;

    /// Makes the empty file `name`; it stays empty on the disk until [`Destination::finish`].
    fn create(
        &mut self,
        dir: Self::Dir,
        name: &str,
        mtime_ns: u64,
    ) -> Result<Self::Writer, DestFault>;
    fn write(&mut self, w: &mut Self::Writer, data: &[u8]) -> Result<(), DestFault>;
    /// Makes the file complete. On an error the file is gone (FAT drops it whole).
    fn finish(&mut self, w: Self::Writer) -> Result<(), DestFault>;
    /// Drops a file being written, entry and data.
    fn abort(&mut self, w: Self::Writer) -> Result<(), DestFault>;

    /// Reads the file `name` of `dir` from the disk, in order, into `sink`; answers its length.
    fn read_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        sink: &mut dyn FnMut(&[u8]),
    ) -> Result<u64, DestFault>;
    /// Moves the file `from` of `from_dir` to `to` in `to_dir`. Not atomic on FAT (module
    /// docs of [`super`]).
    fn rename(
        &mut self,
        from_dir: Self::Dir,
        from: &str,
        to_dir: Self::Dir,
        to: &str,
    ) -> Result<(), DestFault>;
    fn remove(&mut self, dir: Self::Dir, name: &str) -> Result<(), DestFault>;
    /// Makes every change so far durable.
    fn flush(&mut self) -> Result<(), DestFault>;
    /// Flushes and closes (FAT: marks the volume clean last).
    fn close(self) -> Result<(), DestFault>
    where
        Self: Sized;
}
