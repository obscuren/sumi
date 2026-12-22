//! The export disk, as the engine sees it ([`Destination`]).
//!
//! The trait is what the engine needs from any destination format: names (map, fold, check),
//! directories, staged files written in order and made complete, a readback through the same
//! open volume (a second open of the export disk is refused: `sumi-blk` admits one writer
//! alone, 6J-5), rename, removal, flush and close.
//!
//! Two formats implement it:
//!
//! - [`super::FatDestination`] over `sumi-fat` (6K-3, K-E1): no owner or mode, times in
//!   two-second steps of local time, files below 4 GiB.
//! - [`super::KuraDestination`] over a second Kura pool (6K-4b, invariant K-E4): a separately
//!   opened writable pool with its own engine instance, written into its one volume
//!   `export`. Exported files keep the source's owner, mode and exact modification time
//!   ([`Fidelity`] says so); owner-accepted by default on 2026-12-19, under the owner's
//!   standing instruction to use the defaults for what was not answered. What the export
//!   makes for itself there (directories, its job folder and records) belongs to the account
//!   the destination was opened for, mode `0700` (directories) or `0600` (files).
//!
//! The engine passes a new file's attributes in [`NewFile`]: the source's owner and mode for
//! an exported file, its partial copy and its damage report, none for the engine's own
//! files. FAT keeps only the time; a Kura destination keeps all of it, but every staging and
//! partial copy is created without set-id bits, which [`Destination::publish`] gives a
//! complete file whose readback matched just before it gives it its name (a partial copy
//! never has them; the coordinator's direction of 2026-12-20). Beyond that the engine is
//! the same for both: a Kura destination keeps the job folder, the staging names and the
//! completion record of FAT (one engine path keeps one set of restart rules). Each
//! [`Destination::flush`] is at least one Kura commit; the destination also commits on its
//! own (8 MiB of unwritten blocks, 64 reserving calls, or a call refused for room; module
//! docs of [`super::kura`]), which can make durable what a cut on FAT may leave too (a
//! staging file, part of a batch's renames). Adding the Kura format changed the engine in
//! five places only (plan 6K-4b): [`Destination::create`] takes a [`NewFile`] instead of a
//! bare time, a complete file is published with its full mode ([`Destination::publish`]),
//! names are measured in UTF-16 units or bytes by [`Fidelity::name_bytes`], the private-data
//! warning no longer needs a destination that drops owners, and the check before each
//! staging file keeps two records' room besides the file (K-E2; it holds on FAT too).
//! For that check [`Destination::free_bytes`] must be what file data can still take.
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
    /// This read would exceed the service's planning budget.
    DirectoryLimit,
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
    /// The destination's own engine answered what the export never expects of it (Kura:
    /// `NotEmpty`, `Busy` or `Invalid`): a state the export did not make, or a bug. Taken as
    /// the disk's loss: every later change is refused and the job stops.
    Unexpected,
}

impl DestFault {
    /// The fault ends the job: nothing more can be written or trusted on this disk.
    pub fn stops_job(&self) -> bool {
        matches!(
            self,
            DestFault::Lost
                | DestFault::ReadOnly
                | DestFault::WritersOpen
                | DestFault::Unexpected
                | DestFault::DirectoryLimit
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
    /// The most UTF-16 units (FAT) or bytes ([`Fidelity::name_bytes`], Kura) in a name.
    pub max_name: usize,
    /// [`Fidelity::max_name`] counts UTF-8 bytes, not UTF-16 units.
    pub name_bytes: bool,
}

/// What a new file on the destination is given (`create`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewFile {
    /// Its modification time (UTC nanoseconds).
    pub mtime_ns: u64,
    /// The source file's owner and mode, for an exported file, its partial copy and its
    /// damage report; `None` for the engine's own files (its records). A destination that
    /// keeps owners ([`Fidelity::owner`]) gives them; FAT keeps none.
    pub owner: Option<FileOwner>,
}

/// A source file's owner and permission bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileOwner {
    pub uid: u32,
    pub gid: u32,
    /// The permission bits to create the file with (`0o7777`): the source's, less the set-id
    /// bits (a staging or partial copy; [`Destination::publish`] gives them at publication),
    /// less execute and sticky as well for a damage report.
    pub mode: u32,
}

/// The export disk (module docs). Every call that changes the disk either does its whole
/// change or, on [`DestFault::NoSpace`] and [`DestFault::TooLarge`], none of its own.
pub trait Destination {
    /// A directory handle.
    type Dir: Copy + PartialEq + core::fmt::Debug;
    /// A file being written. Never logged: FAT's prints its data buffer.
    type Writer;

    /// Ask the live guard beneath every filesystem cache to confirm
    /// this disk again at Run, including plans with no new copies.
    fn revalidate(&mut self) -> Result<(), DestFault>;

    /// Limit each directory read during service planning. Fail before
    /// collecting an oversized directory. Never return a prefix.
    /// `None` restores the ordinary format limits.
    fn limit_directory_entries(&mut self, limit: Option<usize>);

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
    /// The bytes of space a file of `len` bytes takes, in the measure of
    /// [`Destination::free_bytes`].
    fn bytes_for(&self, len: u64) -> u64;
    /// The bytes file data can still take: FAT's free clusters, Kura's data room with room
    /// for the calls that follow kept (module `export::kura`, "Room"). The engine keeps the
    /// next two records' room out of it before each staging file (K-E2).
    fn free_bytes(&self) -> u64;
    /// Whether a file of `len` bytes can be written now ([`DestFault::TooLarge`],
    /// [`DestFault::NoSpace`]); called before every staging file is made.
    fn check_fits(&self, len: u64) -> Result<(), DestFault>;

    fn list(&mut self, dir: Self::Dir) -> Result<Vec<DestEntry>, DestFault>;
    /// The entry `name` answers to in `dir` (by its name or its alias, as the destination
    /// compares names).
    fn lookup(&mut self, dir: Self::Dir, name: &str) -> Result<Option<DestEntry>, DestFault>;
    /// Reopen a published file by its exact name and compare all
    /// representable attributes. The expected time is absent for a
    /// generated damage report whose creation time is local to the run.
    fn matches_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        owner: FileOwner,
        mtime_ns: Option<u64>,
    ) -> Result<bool, DestFault>;
    fn open_dir(&mut self, dir: Self::Dir, name: &str) -> Result<Self::Dir, DestFault>;
    /// Makes the directory `name` (one the export makes for itself: a Kura destination gives
    /// it the account it was opened for, mode `0700`; FAT keeps no owner).
    fn create_dir(
        &mut self,
        dir: Self::Dir,
        name: &str,
        mtime_ns: u64,
    ) -> Result<Self::Dir, DestFault>;

    /// Makes the empty file `name`, with what [`NewFile`] gives that the destination keeps;
    /// it stays empty on the disk until [`Destination::finish`].
    fn create(
        &mut self,
        dir: Self::Dir,
        name: &str,
        new: NewFile,
    ) -> Result<Self::Writer, DestFault>;
    fn write(&mut self, w: &mut Self::Writer, data: &[u8]) -> Result<(), DestFault>;
    /// Makes the file complete, its modification time [`NewFile::mtime_ns`]. On an error the
    /// file is gone (FAT drops it whole).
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
    /// Publishes a staged file: moves it from `from` in `from_dir` to `to` in `to_dir` and,
    /// when `mode` is given, gives it its full kept permission bits (`0o7777`), set-id bits
    /// included, as one step. The engine gives a mode only for a complete file whose readback
    /// matched, and only to a destination that keeps modes ([`Fidelity::mode`]); every
    /// staging and partial copy is created without set-id bits ([`NewFile`]). The file never
    /// has its final name without its mode: Kura sets the mode on the staging copy first, then
    /// renames it, so a failure or a cut leaves it at `from`, with its mode if that call went
    /// through (verified recovery leaves earlier staging files in place),
    /// and refused for an existing `to` (`Exists`) before either call. The default, for a
    /// destination that keeps no mode (FAT), is [`Destination::rename`].
    fn publish(
        &mut self,
        from_dir: Self::Dir,
        from: &str,
        to_dir: Self::Dir,
        to: &str,
        mode: Option<u32>,
    ) -> Result<(), DestFault> {
        let _ = mode;
        self.rename(from_dir, from, to_dir, to)
    }
    /// Makes every change so far durable.
    fn flush(&mut self) -> Result<(), DestFault>;
    /// Flushes and closes (FAT: marks the volume clean last).
    fn close(self) -> Result<(), DestFault>
    where
        Self: Sized;
}
