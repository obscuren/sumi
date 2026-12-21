//! The Kura export disk (KuraFS stage 6, step 6K-4b; recovery spec "Export and partial
//! recovery": "`kura copy-out` targets a distinct writable KuraFS or FAT32 disk", "On KuraFS
//! retain representable attributes under explicit destination authority"; invariant K-E4):
//! [`KuraDestination`], the [`Destination`] over a second, separately opened writable Kura
//! pool.
//!
//! # Which Kura pool is an export disk
//!
//! A Kura pool is an export disk only when it is shown to be one, never by default:
//!
//! - **Where.** Its label decodes (seal checked) at the device's first block (a raw pool,
//!   from the device's start for the size its label gives), or the device holds a GPT with
//!   exactly one partition, of the Kura type, whose first block holds such a label. A raw
//!   label with a GPT backup header at the device's end, a GPT with any other partition, or
//!   a pool known by a backup label alone is not.
//! - **What.** It opens read-only (the engine's own open: label, fences, ring, ledger and the
//!   installation record checked) and holds exactly one live volume, a file volume named
//!   [`EXPORT_VOLUME`] (a home being removed, which `Pool::volumes` leaves out, counts:
//!   `Pool::pending_homes` must be empty), no system (no sealed volume and none named by its
//!   installation record), and no installation record or one naming no default system, no
//!   trial and no provisioning.
//!
//! Installation media (Q15: a Kura pool on `blk1` with the volume `install`) fails the second
//! rule, and so does every system disk (its `sys`, home and service volumes, its default
//! system); the source pool is refused before this by its label's UUID
//! ([`super::AdmitRefusal::SourceDisk`]). Anything else is [`OpenRefusal::KuraPool`]: a pool
//! that does not open, or opens but is not an export disk, is not told apart from media or a
//! system disk, since telling them apart would need trusting what does not open. Nothing is
//! ever formatted or adopted: an export disk is prepared elsewhere (a pool formatted with one
//! file volume `export`), and recovery never makes the volume.
//!
//! # Authority
//!
//! The recovery contract keeps attributes on KuraFS "under explicit destination authority".
//! That authority is the operator's consent of K-E3 ([`super::Consent`]), given on the line
//! [`super::Identity::describe`] shows for a disk this rule admitted, which ends "files keep
//! their owners and permissions": one consent, for that disk and session, and no other
//! (6K-4b ruling 14).
//!
//! # The pool
//!
//! [`KuraDestination::open`] first opens the pool read-only through a device that refuses
//! writes and checks the rules above again; only then does it open the pool for writing,
//! with its own engine instance (nothing is shared with the source pool, which stays
//! read-only, K-R2), and checks them once more.
//!
//! **Commits.** Every [`Destination::flush`] commits ([`Pool::commit`]) and the close is the
//! last commit. Besides those the destination commits on its own, writers open or not:
//!
//! - **Before a changing call**, once the pool holds [`crate::DIRTY_COMMIT_BLOCKS`] changed
//!   blocks (8 MiB), or once the call's reserving pool calls would pass [`crate::BATCH_OPS`]
//!   since the last commit: `kurafsd`'s own bounds, so a long file is never held in memory
//!   whole. Every pool call that reserves room until the next commit (pool.rs "Space")
//!   counts: a directory is two (it and its time), a finish two (the time, and the unlink
//!   should that fail).
//! - **On a call refused for room**: the pool's caller rule (pool.rs "Space": "On
//!   `NoSpace`, commit and retry once"), as `kurafsd` does, with the keep shortened: before
//!   that commit the destination asks the pool to keep only its four newest roots
//!   ([`Pool::press_keep`]), so what older roots hold comes free, and the commit gives back
//!   what the calls since the last one reserved too. An export disk needs no history:
//!   restart reads only its newest commit, so the destination opts its pool in to giving
//!   history for room at the open ([`Pool::give_history_for_room`]; 6K-4b rulings 23 and
//!   24), which also presses the pool when blocks of another kind pending release hold a
//!   refused call's room; no other pool does. Refused again, the pool is full and the call
//!   is `NoSpace`.
//!
//! Such a commit makes durable only what a cut on FAT may leave too: staging files under
//! numbers the completion record reserved, a record not yet read back (unreadable if
//! incomplete; the older one stays the newest), and part of a batch's renames after its
//! record (K-E2's restart rules handle each). Nothing else commits, so a cut leaves the pool
//! at its last commit. A commit error fails the pool: the disk's damage if the error says the
//! pool is damaged, else its loss. What the engine writes between two flushes is a write
//! phase to the session's [`super::Guarded`] device as on FAT (the pool's own flushes inside
//! a commit start more of them). The pool's label is written only when it is formatted, so
//! the identity sectors (the label's first sector, and on GPT the protective MBR and the GPT
//! header) are never written by an export.
//!
//! **Room.** [`Destination::free_bytes`] is the volume's data room, [`Pool::room`]: the most one
//! call could write now, its own metadata counted, asked of the pool's own reservation rule (its
//! margin and every chunk kind's floor kept), counting what a shortened keep would free (the
//! retry's commit above frees it, on this pool, which gives history for room).
//! [`Destination::check_fits`] asks the same room. [`Destination::bytes_for`] is a file's data
//! blocks (a volume keeping two copies counts each block once: so does its room). The engine checks
//! before each staging file that it fits with two records' room kept besides (K-E2), so a file that
//! does not fit is refused whole, `NoSpace`, before anything of it is written, the later files are
//! still tried, and a job larger than the disk exports what fits and, in every case tried, ends
//! closed. The room moves as the pool's metadata grows; the two records and the shortened keep
//! cover that in every case tried (a sweep of 220 disk and file sizes found no stop), but a record
//! can still be refused near full (`NoSpaceForRecord`, K-E4's gaps). No metadata room is kept
//! besides: review round 3 kept some, and no case needed it (6K-4b ruling 20). A Kura disk takes
//! less file data than a FAT disk of its size: the pool keeps a margin, a protected hold and two
//! copies of its metadata (a 32 MiB disk takes about 14 MiB of file data).
//!
//! # What files keep
//!
//! An exported file (its staging copy, published by rename) keeps the source's owner, group,
//! permission bits (`0o7777`) and exact modification time ([`NewFile`]; owner-accepted by
//! default 2026-12-19), but its set-id bits only once it is complete and its readback
//! matched: the engine creates every staging copy without them (and [`Destination::create`]
//! clears them whatever it is asked, as a second guard) and gives them with
//! [`Destination::publish`] (the coordinator's direction of 2026-12-20). The publish sets
//! the full mode on the staging copy first, then renames it to its final name (6K-4b ruling
//! 19): a file never has its final name without its mode, and each call, refused for room,
//! commits and retries as any other. A commit or a cut between the two leaves, under its
//! staging name in the job folder, the very file the publish would have named (complete,
//! its readback matched) with its set-id bits. The job folder is private to the export
//! account. A recovery restart leaves that staging file in place. The earlier record
//! alone cannot authorize deleting it (K-E2). Only a complete, verified staging copy in
//! its publish step can have set-id bits.
//!
//! A partial copy keeps the owner, group and time, and its mode less the set-id bits; its
//! damage report takes the file's owner and its permission bits without execute, set-id and
//! sticky bits. What the export makes for itself (directories on
//! the way to a file, the job folder, its records) belongs to the [`ExportOwner`] the
//! destination was opened for, mode `0700` for directories and `0600` for records. Change
//! times, and the time of every commit, are the one `now_ns` given at the open; creation
//! times are the pool's own.
//!
//! # Names
//!
//! Names are compared byte for byte (Kura has no case folding). A source name is kept unless
//! it is not UTF-8, holds a control character, `/` or `\` (which the completion record
//! refuses), is empty, `.` or `..`, is `.versions` (reserved by Kura), or is longer than 255
//! bytes. Each such character or invalid sequence becomes `_`, an empty or dot name becomes
//! underscores, `.versions` becomes `_.versions`, and a long name is cut by bytes at a
//! character boundary keeping its extension; each with the same change bits as FAT
//! (`sumi_fat::name::change`).
//!
//! # Damage and loss
//!
//! An engine error that says the pool is damaged where it was read (no good copy of a block)
//! is [`DestFault::Damaged`] for that entry, and from then on every change is refused with it
//! (6K-4 ruling 17 as on FAT, accepted by the owner 2026-12-19): [`super::execute`] writes
//! nothing more ([`super::Stop::DestinationDamaged`]), and nothing more is committed. A copy
//! the pool repairs from its twin is not damage. A failed pool or a disk error is
//! [`DestFault::Lost`]; an answer the export never expects (`NotEmpty`, `Busy`, `Invalid`) is
//! [`DestFault::Unexpected`]; both latch and refuse every later change (damage, once found,
//! is the answer before a loss). No state an export disk can be in answers `Unexpected` to
//! the calls the destination makes today: `Busy` comes only from calls it never makes
//! (snapshots, clones, homes, usage queries), and `Invalid` from a symlink (which the pool
//! cannot make yet) or a directory moved into itself (the destination moves files only). It
//! is a guard for a later engine, and admission needs no rule for it.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sumi_fat::{Device, DeviceError};
use sumi_kurafs::format::Label;
use sumi_kurafs::gpt::KURA_POOL_TYPE;
use sumi_kurafs::{
    BLOCK, Disk, DiskError, Error, MAX_FILE, Mode, ObjId, ObjKind, OpenError, Owner, Pool,
    ROOT_OBJ, Room, TrialState, VolId, VolumeKind,
};

use super::admit::{Access, Identity, Layout};
use super::dest::{DestEntry, DestFault, Destination, Fidelity, NewFile};
use super::fat::{AsDisk, OpenRefusal, Window};
use super::names::{Limit, cut, split_ext};
use super::record::plain;

/// The one volume a Kura export disk holds, where the export writes.
pub const EXPORT_VOLUME: &str = "export";

/// The longest name, in bytes.
const NAME_MAX: usize = 255;
/// A name Kura keeps for itself.
const RESERVED: &str = ".versions";
/// What the export makes for itself: directories and files.
pub const OWN_DIR_MODE: u32 = 0o700;
pub const OWN_FILE_MODE: u32 = 0o600;
/// The set-user-id and set-group-id bits.
const SET_ID: u32 = 0o6000;

/// Who owns what the export makes for itself on a Kura disk (its directories, job folder and
/// records). 6K-6 gives the account the export runs as ([`super::Job::account`] and its
/// group).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportOwner {
    pub uid: u32,
    pub gid: u32,
}

/// A `sumi_fat` device as a Kura disk. `write`: writes and flushes go through; otherwise both
/// are refused with `Io` (the read-only looks).
pub(crate) struct KuraDisk<Dv: Device> {
    dev: Dv,
    write: bool,
}

fn disk_error(e: DeviceError) -> DiskError {
    match e {
        DeviceError::Io => DiskError::Io,
        DeviceError::Gone => DiskError::Gone,
        DeviceError::OutOfRange => DiskError::OutOfRange,
        DeviceError::Unaligned => DiskError::Unaligned,
    }
}

fn device_error(e: DiskError) -> DeviceError {
    match e {
        DiskError::Io => DeviceError::Io,
        DiskError::Gone => DeviceError::Gone,
        DiskError::OutOfRange => DeviceError::OutOfRange,
        DiskError::Unaligned => DeviceError::Unaligned,
    }
}

impl<Dv: Device> Disk for KuraDisk<Dv> {
    fn revalidate(&mut self) -> Result<(), DiskError> {
        self.dev.revalidate().map_err(disk_error)
    }

    fn size(&self) -> u64 {
        self.dev.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.dev.read(off, buf).map_err(disk_error)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        if !self.write {
            return Err(DiskError::Io);
        }
        self.dev.write(off, buf).map_err(disk_error)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        if !self.write {
            return Err(DiskError::Io);
        }
        self.dev.flush().map_err(disk_error)
    }
}

/// The label at byte `at` of `dev`, if one decodes there (its seal checked).
fn label_at<Dv: Device>(dev: &mut Dv, at: u64) -> Result<Option<Label>, OpenRefusal> {
    let end = at.checked_add(BLOCK as u64);
    if end.is_none_or(|e| e > dev.size()) {
        return Ok(None);
    }
    let mut b = vec![0u8; BLOCK];
    dev.read(at, &mut b).map_err(OpenRefusal::Device)?;
    Ok(<&[u8; BLOCK]>::try_from(b.as_slice())
        .ok()
        .and_then(|b| Label::decode(b).ok()))
}

/// Where the pool of a Kura export disk lies: `(offset, length, layout)` (module docs,
/// "Where"). Reads only.
pub(crate) fn locate<Dv: Device>(dev: &mut Dv) -> Result<(u64, u64, Layout), OpenRefusal> {
    let size = dev.size();
    let whole = size - size % BLOCK as u64;
    if whole < BLOCK as u64 {
        return Err(OpenRefusal::KuraPool);
    }
    if let Some(label) = label_at(dev, 0)? {
        // A GPT backup header at the end beside a raw pool: which one is current cannot be
        // told.
        let mut s = vec![0u8; sumi_fat::SECTOR];
        dev.read(size - sumi_fat::SECTOR as u64, &mut s)
            .map_err(OpenRefusal::Device)?;
        if s.get(..8) == Some(&b"EFI PART"[..]) {
            return Err(OpenRefusal::KuraPool);
        }
        // The pool's own size, which may be less than the device's.
        let len = label
            .pool_blocks
            .checked_mul(BLOCK as u64)
            .filter(|&l| l <= whole)
            .ok_or(OpenRefusal::KuraPool)?;
        return Ok((0, len, Layout::Whole));
    }
    use sumi_kurafs::gpt::{GptError, partitions};
    let parts = match partitions(&mut AsDisk(&mut *dev)) {
        Ok(p) => p,
        Err(GptError::Disk(e)) => return Err(OpenRefusal::Device(device_error(e))),
        Err(_) => return Err(OpenRefusal::KuraPool),
    };
    let [(kind, start, len)] = parts.as_slice() else {
        return Err(OpenRefusal::KuraPool);
    };
    let (start, len) = (*start, *len);
    let in_range = start.checked_add(len).is_some_and(|e| e <= size);
    if *kind != KURA_POOL_TYPE
        || !in_range
        || !start.is_multiple_of(BLOCK as u64)
        || !len.is_multiple_of(BLOCK as u64)
        || label_at(dev, start)?.is_none()
    {
        return Err(OpenRefusal::KuraPool);
    }
    Ok((start, len, Layout::Gpt))
}

fn open_refusal(e: OpenError) -> OpenRefusal {
    match e {
        OpenError::Disk(d) => OpenRefusal::Device(device_error(d)),
        _ => OpenRefusal::KuraPool,
    }
}

/// The export volume of an open pool, if the pool is an export disk (module docs, "What").
fn export_volume<D: Disk>(pool: &mut Pool<D>) -> Result<(VolId, [u8; 16]), OpenRefusal> {
    let seen = |e: Error| match e {
        Error::Disk(d) => OpenRefusal::Device(device_error(d)),
        _ => OpenRefusal::KuraPool,
    };
    // `volumes` leaves out a home being removed (`Pool::pending_homes`): every live volume
    // counts.
    if !pool.pending_homes().map_err(seen)?.is_empty() {
        return Err(OpenRefusal::KuraPool);
    }
    let vols = pool.volumes().map_err(seen)?;
    let [v] = vols.as_slice() else {
        return Err(OpenRefusal::KuraPool);
    };
    if v.name != EXPORT_VOLUME || v.kind != VolumeKind::File {
        return Err(OpenRefusal::KuraPool);
    }
    let id = v.id;
    if pool.volume(EXPORT_VOLUME).map_err(seen)? != Some(id) {
        return Err(OpenRefusal::KuraPool);
    }
    if !pool.systems().map_err(seen)?.is_empty() {
        return Err(OpenRefusal::KuraPool);
    }
    if let Some(r) = pool.install_record()
        && (r.default_system.is_some()
            || r.provisioned.is_some()
            || r.fresh
            || r.trial != TrialState::None)
    {
        return Err(OpenRefusal::KuraPool);
    }
    Ok((id, v.uuid))
}

/// What [`inspect`] found: where the pool lies and its UUID.
pub(crate) struct Seen {
    pub(crate) placed: (u64, u64, Layout),
    pub(crate) uuid: [u8; 16],
    pub(crate) volume: [u8; 16],
}

/// Whether `dev` is a Kura export disk (module docs), opening its pool read-only through a
/// view that refuses every write. Reads only.
pub(crate) fn inspect<Dv: Device>(dev: &mut Dv) -> Result<Seen, OpenRefusal> {
    let placed = locate(&mut *dev)?;
    let (offset, len, _) = placed;
    let w = Window::new(&mut *dev, offset, len)?;
    let mut pool = Pool::open(
        KuraDisk {
            dev: w,
            write: false,
        },
        Mode::ReadOnly,
    )
    .map_err(open_refusal)?;
    let (_, volume) = export_volume(&mut pool)?;
    Ok(Seen {
        placed,
        uuid: pool.uuid(),
        volume,
    })
}

/// A file being written to a Kura export disk. Holds no data.
#[derive(Debug)]
pub struct KuraWriter {
    dir: ObjId,
    obj: ObjId,
    name: Vec<u8>,
    off: u64,
    mtime_ns: u64,
}

/// The pool a Kura export disk opens.
type KuraPool<Dv> = Pool<KuraDisk<Window<Dv>>>;

/// A Kura export disk (module docs).
pub struct KuraDestination<Dv: Device> {
    pool: KuraPool<Dv>,
    directory_limit: Option<usize>,
    vol: VolId,
    placed: (u64, u64, Layout),
    ours: ExportOwner,
    now_ns: u64,
    read_only: bool,
    /// A read found damage: every change is refused since.
    damaged: bool,
    /// The pool failed or its disk erred: every change is refused since.
    lost: bool,
    /// Writers given out and not yet finished or aborted.
    writers: usize,
    /// Reserving pool calls since the last commit (module docs, "The pool").
    changes: u32,
}

/// A Kura engine error as the export engine sees it.
fn fault(e: Error) -> DestFault {
    match e {
        Error::NotFound => DestFault::NotFound,
        Error::Exists => DestFault::Exists,
        Error::NotDir => DestFault::NotDir,
        Error::IsDir => DestFault::IsDir,
        Error::InvalidName => DestFault::Name,
        Error::NoSpace => DestFault::NoSpace,
        Error::TooBig => DestFault::TooLarge,
        Error::ReadOnly => DestFault::ReadOnly,
        Error::Damaged(_) => DestFault::Damaged,
        Error::Disk(_) | Error::Failed => DestFault::Lost,
        Error::NotEmpty | Error::Busy | Error::Invalid => DestFault::Unexpected,
    }
}

impl<Dv: Device> KuraDestination<Dv> {
    /// Finds the pool on `dev` and opens it for writing (module docs, "The pool"): read-only
    /// first, refusing what is not an export disk ([`OpenRefusal::KuraPool`]), then writable,
    /// checked again. What the export makes for itself belongs to `ours`; `now_ns` is the
    /// time of every change and commit. Writes nothing itself (the pool's own open may: a
    /// writable Kura open settles what its last session left).
    pub fn open(dev: Dv, ours: ExportOwner, now_ns: u64) -> Result<Self, OpenRefusal> {
        Self::open_in(dev, ours, now_ns, Mode::ReadWrite, None)
    }

    /// Finds the pool on `dev` and opens it read-only, for restart validation
    /// ([`super::check`]) only: every change answers [`DestFault::ReadOnly`] and
    /// [`super::execute`] refuses it ([`super::Stop::ReadOnly`]). Writes nothing.
    pub fn open_to_check(dev: Dv, ours: ExportOwner, now_ns: u64) -> Result<Self, OpenRefusal> {
        Self::open_in(dev, ours, now_ns, Mode::ReadOnly, None)
    }

    /// Recheck the volume UUID at the last read-only boundary. A
    /// recreated volume can have the same name and pool label.
    pub(crate) fn open_confirmed(
        dev: Dv,
        ours: ExportOwner,
        now_ns: u64,
        access: Access,
        id: &Identity,
    ) -> Result<Self, OpenRefusal> {
        let mode = match access {
            Access::Write => Mode::ReadWrite,
            Access::Check => Mode::ReadOnly,
        };
        Self::open_in(dev, ours, now_ns, mode, Some(id))
    }

    fn open_in(
        mut dev: Dv,
        ours: ExportOwner,
        now_ns: u64,
        mode: Mode,
        expected: Option<&Identity>,
    ) -> Result<Self, OpenRefusal> {
        let seen = inspect(&mut dev)?;
        let placed = seen.placed;
        if expected.is_some_and(|id| {
            placed != (id.offset, id.len, id.layout)
                || seen.uuid != id.pool
                || seen.volume != id.volume
        }) {
            return Err(OpenRefusal::KuraPool);
        }
        let (offset, len, _) = placed;
        let w = Window::new(dev, offset, len)?;
        let write = mode == Mode::ReadWrite;
        let mut pool = Pool::open(KuraDisk { dev: w, write }, mode).map_err(open_refusal)?;
        let (vol, volume) = export_volume(&mut pool)?;
        if volume != seen.volume || pool.uuid() != seen.uuid {
            return Err(OpenRefusal::KuraPool);
        }
        // An export disk is the one pool whose history nobody reads (restart reads its newest
        // commit only): it gives history for room (module docs, "Commits"; 6K-4b ruling 24).
        pool.give_history_for_room();
        Ok(KuraDestination {
            pool,
            directory_limit: None,
            vol,
            placed,
            ours,
            now_ns,
            read_only: !write,
            damaged: false,
            lost: false,
            writers: 0,
            changes: 0,
        })
    }

    /// Where the pool lies: byte offset, length and layout.
    pub(crate) fn placed(&self) -> (u64, u64, Layout) {
        self.placed
    }

    /// The pool's UUID.
    pub fn uuid(&self) -> [u8; 16] {
        self.pool.uuid()
    }

    /// The export volume.
    pub fn volume(&self) -> VolId {
        self.vol
    }

    /// A Kura answer as the engine sees it, noting damage and loss.
    fn seen<T>(&mut self, r: Result<T, Error>) -> Result<T, DestFault> {
        r.map_err(|e| {
            let f = fault(e);
            match f {
                DestFault::Damaged => self.damaged = true,
                DestFault::Lost | DestFault::Unexpected => self.lost = true,
                _ => {}
            }
            f
        })
    }

    /// Commits. Any error fails the pool (the engine's rule), so it latches as the disk's
    /// damage (an error that says the pool is damaged) or else its loss: one of the two.
    fn commit(&mut self) -> Result<(), DestFault> {
        let r = self.pool.commit(self.now_ns).map(|_| ());
        self.committed(r)
    }

    /// What a commit answered: on an error the pool is failed, so its damage (if the error
    /// says the pool is damaged) or else its loss latches.
    fn committed(&mut self, r: Result<(), Error>) -> Result<(), DestFault> {
        match r {
            Ok(()) => {
                self.changes = 0;
                Ok(())
            }
            Err(e) => {
                if fault(e) == DestFault::Damaged {
                    self.damaged = true;
                    Err(DestFault::Damaged)
                } else {
                    self.lost = true;
                    Err(DestFault::Lost)
                }
            }
        }
    }

    /// Before a changing call that makes up to `calls` reserving pool calls: commits first
    /// once the pool holds `DIRTY_COMMIT_BLOCKS` changed blocks, or once those calls would
    /// pass `BATCH_OPS` reserving calls since the last commit, writers open or not (module
    /// docs, "The pool"). The calls count themselves ([`Self::reserving`]).
    fn pace(&mut self, calls: u32) -> Result<(), DestFault> {
        self.change()?;
        if self.pool.dirty_blocks() >= crate::DIRTY_COMMIT_BLOCKS
            || self.changes.saturating_add(calls) > crate::BATCH_OPS
        {
            self.commit()?;
        }
        Ok(())
    }

    /// One reserving pool call, counted toward `BATCH_OPS`. Refused for room, it asks the
    /// pool to shorten the keep ([`Pool::press_keep`]), commits and runs once more (pool.rs
    /// "Space": "On `NoSpace`, commit and retry once"); refused again, the pool is full and
    /// the answer is [`DestFault::NoSpace`]. A refused call changes
    /// nothing, so each commit holds only what came before it.
    fn reserving<T>(
        &mut self,
        mut call: impl FnMut(&mut KuraPool<Dv>) -> Result<T, Error>,
    ) -> Result<T, DestFault> {
        self.changes = self.changes.saturating_add(1);
        let r = match call(&mut self.pool) {
            Err(Error::NoSpace) => {
                self.pool.press_keep();
                self.commit()?;
                self.changes = 1;
                call(&mut self.pool)
            }
            r => r,
        };
        self.seen(r)
    }

    /// What the pool can still take (module docs, "Room"); none on an error.
    fn room(&self) -> Room {
        self.pool
            .room(self.vol, 0)
            .unwrap_or(Room { data: 0, meta: 0 })
    }

    /// Blocks changed and not yet committed (the pool's count).
    pub fn dirty_blocks(&self) -> u64 {
        self.pool.dirty_blocks()
    }

    /// Whether a change may go on: not read-only, no damage found, not lost.
    fn change(&self) -> Result<(), DestFault> {
        if self.read_only {
            Err(DestFault::ReadOnly)
        } else if self.damaged {
            Err(DestFault::Damaged)
        } else if self.lost {
            Err(DestFault::Lost)
        } else {
            Ok(())
        }
    }

    fn entry(&mut self, name: &[u8], obj: ObjId) -> Result<DestEntry, DestFault> {
        let r = self.pool.stat(self.vol, obj);
        let st = self.seen(r)?;
        Ok(DestEntry {
            name: String::from_utf8_lossy(name).into_owned(),
            alias: None,
            is_dir: st.kind == ObjKind::Dir,
            len: st.size,
        })
    }

    /// The object `name` names in `dir`, and what it is.
    fn find(&mut self, dir: ObjId, name: &str) -> Result<Option<(ObjId, ObjKind)>, DestFault> {
        let r = self.pool.lookup(self.vol, dir, name.as_bytes());
        let Some(obj) = self.seen(r)? else {
            return Ok(None);
        };
        let r = self.pool.stat(self.vol, obj);
        Ok(Some((obj, self.seen(r)?.kind)))
    }

    /// The file `name` in `dir`: `NotFound`, or `IsDir` for a directory.
    fn file(&mut self, dir: ObjId, name: &str) -> Result<ObjId, DestFault> {
        match self.find(dir, name)? {
            None => Err(DestFault::NotFound),
            Some((_, ObjKind::Dir)) => Err(DestFault::IsDir),
            Some((obj, _)) => Ok(obj),
        }
    }
}

impl<Dv: Device> Destination for KuraDestination<Dv> {
    type Dir = ObjId;
    type Writer = KuraWriter;

    fn revalidate(&mut self) -> Result<(), DestFault> {
        let r = self.pool.revalidate_disk().map_err(Error::Disk);
        self.seen(r)
    }

    fn limit_directory_entries(&mut self, limit: Option<usize>) {
        self.directory_limit = limit;
    }

    fn fidelity(&self) -> Fidelity {
        Fidelity {
            owner: true,
            mode: true,
            time_step_ns: 1,
            local_time: false,
            max_file: MAX_FILE,
            max_name: NAME_MAX,
            name_bytes: true,
        }
    }

    fn root(&self) -> Self::Dir {
        ROOT_OBJ
    }

    fn map_name(&self, raw: &[u8]) -> (String, u8) {
        use sumi_fat::name::change;
        let mut changes = 0u8;
        let mut name = String::new();
        for chunk in raw.utf8_chunks() {
            for c in chunk.valid().chars() {
                if c == '\\' || c == '/' || c.is_control() {
                    changes |= change::CHARACTER;
                    name.push('_');
                } else {
                    name.push(c);
                }
            }
            if !chunk.invalid().is_empty() {
                changes |= change::INVALID_UTF8;
                name.push('_');
            }
        }
        if name.is_empty() || name == "." || name == ".." {
            changes |= change::EMPTY_OR_DOT;
            name = "_".repeat(name.len().max(1));
        }
        if name == RESERVED {
            changes |= change::RESERVED;
            name.insert(0, '_');
        }
        if name.len() > NAME_MAX {
            changes |= change::SHORTENED;
            let (stem, ext) = split_ext(&name);
            let limit = Limit {
                max: NAME_MAX - ext.len(),
                bytes: true,
            };
            name = alloc::format!("{}{ext}", cut(stem, limit));
        }
        (name, changes)
    }

    fn valid(&self, name: &str) -> bool {
        name.len() <= NAME_MAX && name != RESERVED && plain(name)
    }

    fn fold(&self, name: &str) -> String {
        String::from(name)
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn damaged(&self) -> bool {
        self.damaged
    }

    fn bytes_for(&self, len: u64) -> u64 {
        // Its data blocks, in the room's logical blocks (a volume keeping two copies counts
        // one: the room does too); the room counts the write's own metadata.
        len.div_ceil(BLOCK as u64).saturating_mul(BLOCK as u64)
    }

    fn free_bytes(&self) -> u64 {
        self.room().data.saturating_mul(BLOCK as u64)
    }

    fn check_fits(&self, len: u64) -> Result<(), DestFault> {
        if len > MAX_FILE {
            return Err(DestFault::TooLarge);
        }
        let blocks = len.div_ceil(BLOCK as u64);
        if blocks > self.room().data {
            return Err(DestFault::NoSpace);
        }
        Ok(())
    }

    fn list(&mut self, dir: Self::Dir) -> Result<Vec<DestEntry>, DestFault> {
        let mut out = Vec::new();
        let mut start = 0;
        loop {
            let r = self
                .pool
                .read_dir(self.vol, dir, start, crate::tree::PAGE_ENTRIES);
            let page = self.seen(r)?;
            // Check before statting or retaining this page. A partial
            // listing could hide a name the export must not overwrite.
            if self
                .directory_limit
                .is_some_and(|limit| out.len().saturating_add(page.entries.len()) > limit)
            {
                return Err(DestFault::DirectoryLimit);
            }
            for e in page.entries {
                out.push(self.entry(&e.name, e.obj)?);
            }
            match page.next {
                Some(n) => start = n,
                None => return Ok(out),
            }
        }
    }

    fn lookup(&mut self, dir: Self::Dir, name: &str) -> Result<Option<DestEntry>, DestFault> {
        let r = self.pool.lookup(self.vol, dir, name.as_bytes());
        match self.seen(r)? {
            None => Ok(None),
            Some(obj) => Ok(Some(self.entry(name.as_bytes(), obj)?)),
        }
    }

    fn matches_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        owner: super::FileOwner,
        mtime_ns: Option<u64>,
    ) -> Result<bool, DestFault> {
        let obj = self.file(dir, name)?;
        let r = self.pool.stat(self.vol, obj);
        let st = self.seen(r)?;
        Ok(st.kind == ObjKind::File
            && st.nlink == 1
            && (st.uid, st.gid, st.mode) == (owner.uid, owner.gid, owner.mode)
            && mtime_ns.is_none_or(|t| t == st.mtime_ns))
    }

    fn open_dir(&mut self, dir: Self::Dir, name: &str) -> Result<Self::Dir, DestFault> {
        match self.find(dir, name)? {
            None => Err(DestFault::NotFound),
            Some((obj, ObjKind::Dir)) => Ok(obj),
            Some(_) => Err(DestFault::NotDir),
        }
    }

    fn create_dir(
        &mut self,
        dir: Self::Dir,
        name: &str,
        mtime_ns: u64,
    ) -> Result<Self::Dir, DestFault> {
        // Two reserving calls: the directory, then its time.
        self.pace(2)?;
        let owner = Owner {
            uid: self.ours.uid,
            gid: self.ours.gid,
            mode: OWN_DIR_MODE,
        };
        let (vol, now) = (self.vol, self.now_ns);
        let obj =
            self.reserving(|p| p.create(vol, dir, name.as_bytes(), ObjKind::Dir, owner, now))?;
        self.reserving(|p| p.set_mtime(vol, obj, mtime_ns, now))?;
        Ok(obj)
    }

    fn create(
        &mut self,
        dir: Self::Dir,
        name: &str,
        new: NewFile,
    ) -> Result<Self::Writer, DestFault> {
        self.pace(1)?;
        let owner = match new.owner {
            // Never set-id here, whatever the engine asks: a file gets those bits only from
            // `publish`, complete and verified (module docs, "What files keep").
            Some(o) => Owner {
                uid: o.uid,
                gid: o.gid,
                mode: o.mode & 0o7777 & !SET_ID,
            },
            None => Owner {
                uid: self.ours.uid,
                gid: self.ours.gid,
                mode: OWN_FILE_MODE,
            },
        };
        let (vol, now) = (self.vol, self.now_ns);
        let obj =
            self.reserving(|p| p.create(vol, dir, name.as_bytes(), ObjKind::File, owner, now))?;
        self.writers += 1;
        Ok(KuraWriter {
            dir,
            obj,
            name: name.as_bytes().to_vec(),
            off: 0,
            mtime_ns: new.mtime_ns,
        })
    }

    fn write(&mut self, w: &mut Self::Writer, data: &[u8]) -> Result<(), DestFault> {
        self.pace(1)?;
        let (vol, now, obj, off) = (self.vol, self.now_ns, w.obj, w.off);
        let n = self.reserving(|p| p.write(vol, obj, off, data, now))?;
        if n != data.len() {
            self.lost = true;
            return Err(DestFault::Lost);
        }
        w.off += n as u64;
        Ok(())
    }

    fn finish(&mut self, w: Self::Writer) -> Result<(), DestFault> {
        self.writers = self.writers.saturating_sub(1);
        // Two reserving calls at most: the time, and the unlink if that fails.
        self.pace(2)?;
        let (vol, now) = (self.vol, self.now_ns);
        // The source's time last: every write before set it to now.
        if let Err(f) = self.reserving(|p| p.set_mtime(vol, w.obj, w.mtime_ns, now)) {
            if !f.ends_writing() {
                // The file is gone on an error, as the trait says. Should the unlink fail
                // too, the staging file stays (a staged entry's staging file, which restart
                // removes, K-E2) and the answer is still the first fault.
                let _ = self.reserving(|p| p.unlink(vol, w.dir, &w.name, now));
            }
            return Err(f);
        }
        Ok(())
    }

    fn abort(&mut self, w: Self::Writer) -> Result<(), DestFault> {
        self.writers = self.writers.saturating_sub(1);
        self.pace(1)?;
        let (vol, now) = (self.vol, self.now_ns);
        self.reserving(|p| p.unlink(vol, w.dir, &w.name, now))
    }

    fn read_file(
        &mut self,
        dir: Self::Dir,
        name: &str,
        sink: &mut dyn FnMut(&[u8]),
    ) -> Result<u64, DestFault> {
        let obj = self.file(dir, name)?;
        let r = self.pool.stat(self.vol, obj);
        let size = self.seen(r)?.size;
        let mut buf = vec![0u8; super::DEFAULT_CHUNK];
        let mut total = 0u64;
        loop {
            let r = self.pool.read(self.vol, obj, total, &mut buf);
            let n = self.seen(r)?;
            if n == 0 {
                break;
            }
            sink(buf.get(..n).ok_or(DestFault::Lost)?);
            total += n as u64;
        }
        if total != size {
            // The pool reads to the size it gave; short means the file does not add up.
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
        self.pace(1)?;
        self.file(from_dir, from)?;
        // A Kura rename replaces a file of the new name; the export never overwrites.
        if self.find(to_dir, to)?.is_some() {
            return Err(DestFault::Exists);
        }
        let (vol, now) = (self.vol, self.now_ns);
        self.reserving(|p| p.rename(vol, from_dir, from.as_bytes(), to_dir, to.as_bytes(), now))
    }

    fn publish(
        &mut self,
        from_dir: Self::Dir,
        from: &str,
        to_dir: Self::Dir,
        to: &str,
        mode: Option<u32>,
    ) -> Result<(), DestFault> {
        let Some(mode) = mode else {
            return self.rename(from_dir, from, to_dir, to);
        };
        // Two reserving calls: the mode, then the rename.
        self.pace(2)?;
        let obj = self.file(from_dir, from)?;
        if self.find(to_dir, to)?.is_some() {
            return Err(DestFault::Exists);
        }
        let (vol, now) = (self.vol, self.now_ns);
        // The copy is complete and its readback matched (the engine gives a mode for no other):
        // its full mode first, on its staging name, so it never has its final name without it.
        // Either call refused for room commits and goes once more; a commit between them makes
        // durable a verified staging copy with its mode. A verified
        // restart leaves this earlier copy in the job folder (K-E2).
        self.reserving(|p| p.set_mode(vol, obj, mode & 0o7777, now))?;
        self.reserving(|p| p.rename(vol, from_dir, from.as_bytes(), to_dir, to.as_bytes(), now))
    }

    fn remove(&mut self, dir: Self::Dir, name: &str) -> Result<(), DestFault> {
        self.pace(1)?;
        self.file(dir, name)?;
        let (vol, now) = (self.vol, self.now_ns);
        self.reserving(|p| p.unlink(vol, dir, name.as_bytes(), now))
    }

    fn flush(&mut self) -> Result<(), DestFault> {
        self.change()?;
        if self.writers > 0 {
            return Err(DestFault::WritersOpen);
        }
        self.commit()
    }

    fn close(mut self) -> Result<(), DestFault> {
        if self.read_only {
            return Ok(());
        }
        self.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_kurafs::FormatOptions;
    use sumi_kurafs::sim::SimDisk;

    /// A device over memory.
    struct Mem(Vec<u8>);

    impl Device for Mem {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
            let at = off as usize;
            let src = self.0.get(at..at + buf.len()).ok_or(DeviceError::Io)?;
            buf.copy_from_slice(src);
            Ok(())
        }
        fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
            let at = off as usize;
            let dst = self.0.get_mut(at..at + buf.len()).ok_or(DeviceError::Io)?;
            dst.copy_from_slice(buf);
            Ok(())
        }
        fn flush(&mut self) -> Result<(), DeviceError> {
            Ok(())
        }
    }

    const NOW: u64 = 1_700_000_000_000_000_000;
    const OURS: ExportOwner = ExportOwner { uid: 7, gid: 8 };

    fn export_disk() -> Mem {
        let opts = FormatOptions {
            pool_uuid: [0xd5; 16],
            device_uuid: [2; 16],
            install_uuid: [3; 16],
            now_ns: NOW,
        };
        let mut p = Pool::format(SimDisk::new(40 << 20), &opts).unwrap();
        let owner = Owner {
            uid: 0,
            gid: 0,
            mode: 0o755,
        };
        p.create_volume(EXPORT_VOLUME, [0x10; 16], VolumeKind::File, owner, NOW)
            .unwrap();
        p.commit(NOW).unwrap();
        Mem(p.into_disk().image().to_vec())
    }

    #[test]
    fn what_the_export_never_expects_is_unexpected_and_latches_as_a_loss() {
        for e in [Error::NotEmpty, Error::Busy, Error::Invalid] {
            assert_eq!(fault(e), DestFault::Unexpected, "{e:?}");
            assert!(DestFault::Unexpected.stops_job());
            let mut d = KuraDestination::open(export_disk(), OURS, NOW).unwrap();
            let root = d.root();
            assert_eq!(d.seen::<()>(Err(e)), Err(DestFault::Unexpected));
            let new = NewFile {
                mtime_ns: NOW,
                owner: None,
            };
            assert_eq!(d.create(root, "a", new).err(), Some(DestFault::Lost));
            assert_eq!(d.flush(), Err(DestFault::Lost));
        }
        // Damage latches as damage, and wins over a later loss.
        let mut d = KuraDestination::open(export_disk(), OURS, NOW).unwrap();
        let damage = sumi_kurafs::Damage {
            addr: 1,
            what: sumi_kurafs::DamageKind::Checksum,
            vol: None,
            obj: None,
        };
        let _ = d.seen::<()>(Err(Error::Damaged(damage)));
        let _ = d.seen::<()>(Err(Error::Failed));
        assert_eq!(d.flush(), Err(DestFault::Damaged));
    }

    #[test]
    fn a_new_file_never_has_set_id_bits() {
        let mut d = KuraDestination::open(export_disk(), OURS, NOW).unwrap();
        let root = d.root();
        let new = NewFile {
            mtime_ns: 9,
            owner: Some(super::super::dest::FileOwner {
                uid: 1000,
                gid: 100,
                mode: 0o7755,
            }),
        };
        let w = d.create(root, "a", new).unwrap();
        d.finish(w).unwrap();
        let obj = d.file(root, "a").unwrap();
        assert_eq!(d.pool.stat(d.vol, obj).unwrap().mode, 0o1755);
    }

    /// A file `name` in `dir`, finished: `mode` and no owner change.
    fn file_in(d: &mut KuraDestination<Mem>, dir: ObjId, name: &str, mode: u32) {
        let new = NewFile {
            mtime_ns: 9,
            owner: Some(super::super::dest::FileOwner {
                uid: 1000,
                gid: 100,
                mode,
            }),
        };
        let w = d.create(dir, name, new).unwrap();
        d.finish(w).unwrap();
    }

    #[test]
    fn the_call_bound_commits_exactly_when_the_next_calls_would_pass_it() {
        // An odd count first (a rename is one reserving call), then directories (two each):
        // each commit comes before the call whose reserving calls would pass `BATCH_OPS`
        // since the last commit, and resets the count.
        let mut d = KuraDestination::open(export_disk(), OURS, NOW).unwrap();
        let root = d.root();
        let start = d.pool.last_commit();
        let mut model = 0u32;
        let mut commits = 0u64;
        let mut step = |d: &mut KuraDestination<Mem>, calls: u32, what: &str| {
            if model + calls > crate::BATCH_OPS {
                commits += 1;
                model = 0;
            }
            model += calls;
            assert_eq!(d.pool.last_commit() - start, commits, "{what}");
        };
        file_in(&mut d, root, "a", 0o644);
        step(&mut d, 2, "create and finish");
        d.rename(root, "a", root, "b").unwrap();
        step(&mut d, 1, "rename");
        for i in 0..200 {
            d.create_dir(root, &alloc::format!("d{i}"), NOW).unwrap();
            step(&mut d, 2, &alloc::format!("d{i}"));
        }
        assert!(commits >= 6, "{commits}");
    }

    #[test]
    fn a_commit_that_finds_damage_latches_damage() {
        let mut d = KuraDestination::open(export_disk(), OURS, NOW).unwrap();
        let root = d.root();
        let damage = sumi_kurafs::Damage {
            addr: 1,
            what: sumi_kurafs::DamageKind::Checksum,
            vol: None,
            obj: None,
        };
        assert_eq!(
            d.committed(Err(Error::Damaged(damage))),
            Err(DestFault::Damaged)
        );
        assert!(d.damaged() && !d.lost);
        let new = NewFile {
            mtime_ns: NOW,
            owner: None,
        };
        assert_eq!(d.create(root, "a", new).err(), Some(DestFault::Damaged));
        // Any other error is the pool's loss.
        let mut d = KuraDestination::open(export_disk(), OURS, NOW).unwrap();
        assert_eq!(d.committed(Err(Error::Failed)), Err(DestFault::Lost));
        assert!(d.lost && !d.damaged());
        assert_eq!(d.committed(Ok(())), Ok(()));
    }

    #[test]
    fn a_publish_onto_an_existing_name_changes_nothing() {
        let mut d = KuraDestination::open(export_disk(), OURS, NOW).unwrap();
        let root = d.root();
        file_in(&mut d, root, "staged", 0o755);
        file_in(&mut d, root, "taken", 0o600);
        assert_eq!(
            d.publish(root, "staged", root, "taken", Some(0o4755)),
            Err(DestFault::Exists)
        );
        let staged = d.file(root, "staged").unwrap();
        let taken = d.file(root, "taken").unwrap();
        assert_eq!(d.pool.stat(d.vol, staged).unwrap().mode, 0o755);
        assert_eq!(d.pool.stat(d.vol, taken).unwrap().mode, 0o600);
        // A free name: the mode first, then the name.
        d.publish(root, "staged", root, "free", Some(0o4755))
            .unwrap();
        assert!(d.find(root, "staged").unwrap().is_none());
        let free = d.file(root, "free").unwrap();
        assert_eq!(d.pool.stat(d.vol, free).unwrap().mode, 0o4755);
    }
}
