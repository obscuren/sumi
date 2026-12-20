//! The export engine (KuraFS stage 6, step 6K-4; recovery spec "Export and partial recovery";
//! invariant K-E2): copies files the user selected from a Kura pool to an export disk, verifies
//! every copy, and publishes only what verified.
//!
//! The pieces, and who calls them:
//!
//! - A [`Source`] answers salvage reads (6K-2, [`sumi_kurafs::Pool::read_salvage`]):
//!   [`PoolSource`] over a pool's live view (read-only in rescue, K-R2) or a pinned snapshot.
//!   [`select`] walks a directory into a [`Job`]'s files.
//! - A [`Destination`] is the export disk: [`FatDestination`] over our own FAT32 writer
//!   (`sumi-fat`, 6K-3, K-E1), or [`KuraDestination`] over a second, separately opened writable
//!   Kura pool holding one volume, `export` (6K-4b, K-E4): exported files keep the source's
//!   owner, mode and exact times there (owner-accepted by default 2026-12-19), files over 4 GiB
//!   fit, and each flush is at least one commit. [`FatDestination::open`] probes the device first
//!   ([`probe`]): a Kura pool (installation media is one, Q15) is refused, and so is a volume
//!   whose FAT copies disagree: recovery never opens or trusts one, and the way out is to
//!   export again (owner ruling 2026-12-19). A volume that is dirty (or records disk errors)
//!   with agreeing copies is not written; [`FatDestination::open_to_check`] opens it read-only
//!   so [`check`] can validate what an earlier export left on it (the restart rule). Whether
//!   recovery may write to a dirty volume is an open owner question. A volume a checker left
//!   clean, with agreeing copies, cannot be told from one closed cleanly: it opens, and a
//!   resumed job writes to it after validating every file its record names.
//! - [`prepare`] reads only: it finds an earlier run of the same job on the disk (its completion
//!   record), validates every file that record names against the disk again, and plans the rest:
//!   final names, the collision-free renames and the name changes (the mapping report), files
//!   refused before anything is written (over the destination's largest file, a collision when
//!   the job skips collisions) and the private-data warning ([`Warnings`]). 6K-6 shows that plan
//!   before it asks to go on.
//! - [`execute`] writes, in bounded batches: each file into a staging name, verified by reading
//!   it back through the same volume and comparing with the digest of the bytes the source
//!   gave; a completion record naming the batch; then each file renamed to its final name, and
//!   a flush. It reports one [`Outcome`] per file and goes on after a file's own error; on the
//!   loss of either disk it stops and keeps a truthful incomplete [`Report`].
//!   [`execute_watched`] adds the spec's cancel and progress: a cancel publishes what is staged,
//!   writes the record and closes the disk cleanly.
//!
//! Damage on the export disk (a file or directory there that does not read) is not the
//! disk's loss: validation counts that entry as not exported (and names it, [`Left`]),
//! planning refuses files bound for a directory that does not read
//! ([`Refusal::DamagedDirectory`]), and both go on. But `sumi-fat` refuses every change to a
//! volume once it found damage, because a FAT that lies about one chain may list used
//! clusters as free; so a disk where damage was found takes no writes
//! ([`Stop::DestinationDamaged`]): format it on another computer and export again. Only device
//! errors are the disk's loss ([`Stop::DestinationLost`]). The spec asks to continue independent
//! files after localized errors and to stop affected writes; on a damaged disk every write is
//! affected, so this narrows the first rule to planning and validation (6K-4 ruling 17,
//! accepted by the owner 2026-12-19). A Kura destination keeps the same rule: once a read
//! of its pool finds damage, it refuses every change and commits nothing more.
//!
//! Destination admission (aliases, the source device, overlapping partitions, `kurafsd`
//! sessions) is 6K-5, and `kura copy-out` and the menu 6K-6: they call [`probe`],
//! [`FatDestination::open`], [`select`], [`prepare`] and [`execute_watched`].
//!
//! - Since 6K-5 (invariant K-E3) `kurafsd` is to reach the export disk only through admission
//!   and a session ([`FatDestination::open`] stays public for the engine's own tests):
//!   [`inspect`] looks at the device read-only and refuses what may not be written
//!   (the pool's own disk, installation media and every Kura pool not shown to be an export
//!   disk, every node but [`EXPORT_NODE`], and every volume [`FatDestination::open`]
//!   refuses), the operator's
//!   [`Consent`] names the [`Identity`] shown, [`Candidate::admit`] checks the write-enabled
//!   device against it, and the [`Session`] hands out one destination over a [`Guarded`]
//!   device that checks the disk's identity again before every write phase
//!   ([`Session::open`] for FAT32, [`Session::open_kura`] for a Kura export disk).
//!
//! # Names on the export disk
//!
//! Each job has a folder in the target directory, `<id>.KEX` (`<id>`: the job id's first four
//! bytes in uppercase hex). Every export file is staged there as `<n>.TMP` and moved by rename
//! to its final directory and name; the completion record is `<generation>.REC` there (`<n>` and
//! `<generation>`: eight decimal digits). These are uppercase 8.3 names, which FAT stores in one
//! directory slot without long-name entries, so a cut leaves each whole or absent. The folder
//! stays after the export, holding the last record; a later run of the same job resumes from it.
//! A source name that would take the folder's name gets a `_` first.
//!
//! The job never removes or replaces a file it cannot prove it made. It removes only: in its
//! own folder, staging files its newest valid record identifies (that record's reservation of
//! staging numbers, written before any staging file of the batch, and the staging names of
//! its entries still staged, not those already published, whose names are free again) and
//! older records that decode as this job's; and files this run made (a staging file
//! whose copy failed, a report renamed a moment before its partial's rename failed, a record
//! that read back wrong). Anything else it finds is left where it is and reported
//! ([`Left`]): a staging file or record its record does not identify, half of an earlier
//! partial pair, or a file under a short name alone with the bytes of a lost copy (a checker
//! may have dropped its long name, or the user may own it). Its names stay taken, so the file
//! is exported again under a numbered name.
//!
//! # The completion record
//!
//! FAT has no atomic rename: `sumi-fat` deletes the old name and flushes before it writes the
//! new one, so a cut in between loses the file (K-E1). The record covers that window. Before
//! the first rename of a batch, a record listing every file of the job so far (with each file's
//! final name, staging name, length and BLAKE3 digest) is complete and flushed; only then are
//! the batch's files renamed. A file is *published* by the export once its rename returned and
//! a flush returned after it. On a restart, every file a record names is counted only after
//! its final name is read back with that length and digest; a file whose rename was cut is
//! found under neither name, is reported as not exported, and is exported again. A record is
//! written whole under a new name (generation + 1) and then the older ones are removed; each
//! carries its own digest, so a torn or empty record is ignored and the newest valid one wins.
//! Each record also reserves the staging numbers of the next batch, and the run's first record
//! comes before its first staging file, so after any cut every staging file of the job is one
//! a record identifies. A record is at most 64 MiB ([`Stop::RecordTooLarge`]: several hundred
//! thousand files; split such an export into smaller jobs).
//!
//! # Partial files
//!
//! By default a file with any unreadable byte is not exported ([`Outcome::Damaged`]). With
//! [`Options::best_effort`] it is exported as `<name>.partial`, offsets kept, zeros for every
//! unreadable range, with `<name>.damage.txt` beside it (original length; verified,
//! unreadable, hole ranges; whole damaged units; why). The report is published first, then the
//! partial file, and the pair counts only when both verify; nothing partial is ever written
//! under the original's name.

mod admit;
mod damage;
mod dest;
mod fat;
mod kura;
mod names;
mod plan;
mod record;
mod run;
mod session;
mod source;

use alloc::string::String;
use alloc::vec::Vec;

pub use admit::{
    Access, AdmitRefusal, CONSENT_TTL_NS, Candidate, Consent, Context, EXPORT_NODE, Format,
    IDENTITY_CONTEXT, Identity, Layout, inspect,
};
pub use damage::DamageSummary;
pub use dest::{DestEntry, DestFault, Destination, Fidelity, FileOwner, NewFile};
pub use fat::{FatDestination, OpenRefusal, probe};
pub use kura::{
    EXPORT_VOLUME, ExportOwner, KuraDestination, KuraWriter, OWN_DIR_MODE, OWN_FILE_MODE,
};
pub use plan::{Checked, Planned, Prepared, check, prepare};
pub use run::{execute, execute_watched};
pub use session::{Guarded, Session, SessionError, SessionState, Sessions, Stale};
pub use source::{
    FileRef, MAX_DEPTH, PoolSource, Selection, SkipReason, Skipped, Source, SourceFault, View,
    select, select_public,
};

/// The most bytes one salvage read asks for, and one write gives the destination.
pub const DEFAULT_CHUNK: usize = 64 << 10;

/// One export: what to copy, from which cut, to where, and how.
#[derive(Clone, Debug)]
pub struct Job {
    /// Names this job on the export disk (its record and staging files). The caller picks it
    /// at random for a new export and gives the same id again to resume one.
    pub id: [u8; 16],
    /// The pool and commit the files are read from. A record made from another source is
    /// never resumed ([`Stop::RecordForOtherSource`]).
    pub source: SourceId,
    /// The directory on the export disk the files go into, from its root; missing components
    /// are made. Empty: the root.
    pub target: Vec<String>,
    /// The files, each once; a second file with the same source path is refused.
    pub files: Vec<Selected>,
    /// The time new directories and the record get (UTC nanoseconds).
    pub now_ns: u64,
    /// The uid of the account that runs the export: files of other owners are counted for the
    /// private-data warning ([`Warnings::other_owners`]).
    pub account: u32,
    pub options: Options,
}

/// The source cut a job reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceId {
    pub pool: [u8; 16],
    pub commit: u64,
}

/// The context of [`job_id`]'s key derivation.
pub const JOB_ID_CONTEXT: &str = "org.sumi.kurafs.export.job.v1";

/// The id of the export of directory `dir` of `source` into `target` (KuraFS 6K-6a, a ruling
/// the owner has not seen): the first 16 bytes of a BLAKE3 derive-key digest over them, so
/// the same export asked again is the same job and resumes from its record on the disk
/// ([`prepare`]) instead of exporting every file again under numbered names. The job's
/// options are not part of it: the same export with other options resumes too. Another
/// commit, directory or target is another job.
pub fn job_id(source: SourceId, dir: FileRef, target: &[String]) -> [u8; 16] {
    let mut h = blake3::Hasher::new_derive_key(JOB_ID_CONTEXT);
    h.update(&source.pool);
    h.update(&source.commit.to_le_bytes());
    h.update(&dir.vol.0.to_le_bytes());
    h.update(&dir.obj.0.to_le_bytes());
    h.update(&(target.len() as u64).to_le_bytes());
    for part in target {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&h.finalize().as_bytes()[..16]);
    id
}

/// A file to export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected {
    /// Its path below the selected directory, as Kura names (bytes), the file's name last.
    pub path: Vec<Vec<u8>>,
    pub file: FileRef,
    /// Its length when it was selected (the source is a pinned, read-only view).
    pub len: u64,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub mtime_ns: u64,
    /// Others could not read it on the source: its mode or a directory above it keeps them
    /// out. The private-data warning counts these ([`Warnings::private_files`]).
    pub private: bool,
}

/// What a job does with collisions and damage, and how it batches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Export damaged files as a `.partial` with its `.damage.txt` (module docs) instead of
    /// leaving them out.
    pub best_effort: bool,
    pub collisions: Collisions,
    /// A batch ends after this many files (at least a quarter of the files recorded so far, so
    /// the record's rewrites stay linear in the job), or
    pub batch_files: usize,
    /// after this many staged bytes.
    pub batch_bytes: u64,
    /// The most bytes one read and one write move.
    pub chunk: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            best_effort: false,
            collisions: Collisions::Rename,
            batch_files: 64,
            batch_bytes: 32 << 20,
            chunk: DEFAULT_CHUNK,
        }
    }
}

/// What happens when a final name is taken (without case on FAT), by a file already on the
/// disk or by another file of the job. Nothing is ever overwritten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collisions {
    /// Take the first free `stem (n).ext` and report the mapping.
    Rename,
    /// Leave the file out ([`Refusal::Collision`]).
    Skip,
}

/// Why a file was refused before anything of it was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Longer than the destination's largest file (FAT32: 4 GiB − 1): it is never truncated or
    /// split. It needs a destination that holds larger files (none is built yet).
    TooLarge,
    /// Its final name, or a directory above it, is taken and the job skips collisions.
    Collision,
    /// No free numbered name was found.
    NoFreeName,
    /// The same source path is in the job twice.
    Duplicate,
    /// An empty path, or a component that is not a Kura name (empty, over 255 bytes, `.`,
    /// `..`, or holding `/` or NUL), or a path deeper than the record keeps.
    BadPath,
    /// Its final directory, or one above it, already exists on the export disk and does not
    /// read (damage): nothing is planned into it. The disk then takes no writes at all
    /// ([`Stop::DestinationDamaged`]); this line says which files that directory held up.
    DamagedDirectory,
}

/// What became of one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Verified and published under its final name.
    Exported,
    /// Published by an earlier run of the job, and validated again now.
    AlreadyExported,
    /// Best effort: published as a `.partial` with its `.damage.txt`, both verified.
    Partial {
        partial: String,
        report: String,
        damage: DamageSummary,
    },
    /// An earlier run's partial pair, validated again now.
    AlreadyPartial {
        partial: String,
        report: String,
        damage: DamageSummary,
    },
    /// Not exported: some of its bytes are unreadable (the default leaves damaged files out).
    Damaged(DamageSummary),
    /// Refused before anything was written.
    Refused(Refusal),
    /// The destination has no room for it (refused whole, nothing of it left).
    NoSpace,
    /// The source could not read it (not its data: its metadata, or it is gone).
    SourceError(SourceFault),
    /// The destination failed for this file alone; the job went on.
    DestinationError(DestFault),
    /// The copy read back differs from what the source gave; it was removed.
    VerifyFailed,
    /// Renamed to its final name, but no flush returned after that before the job stopped:
    /// not counted. A restart validates it.
    Unconfirmed,
    /// The job stopped before this file was done ([`Report::stopped`]).
    NotAttempted,
}

impl Outcome {
    /// Counted as recovered: a complete verified file, or a verified partial pair.
    pub fn recovered(&self) -> bool {
        matches!(
            self,
            Outcome::Exported
                | Outcome::AlreadyExported
                | Outcome::Partial { .. }
                | Outcome::AlreadyPartial { .. }
        )
    }
}

/// Why a job stopped before every file was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The source pool or its disk is lost.
    SourceLost(SourceFault),
    /// The export disk failed or is gone; nothing more is written.
    DestinationLost(DestFault),
    /// A read found damage on the export disk ([`DestFault::Damaged`]: a file or directory
    /// on it does not add up), so it takes no more writes: a FAT whose chains do not add up
    /// may also list used clusters as free. What was published before stays counted, and
    /// every file validated or found is in the report ([`Report::left`] names the damaged
    /// entries the job read). Format the disk on another computer and export again.
    DestinationDamaged,
    /// The export disk was opened read-only ([`FatDestination::open_to_check`]: it is dirty
    /// or records disk errors): it was validated and nothing was written.
    ReadOnly,
    /// The completion record could not be written for a reason that is not the disk's loss
    /// (its name is taken, or the job folder is full): nothing more is published. The disk is
    /// still closed cleanly.
    RecordNotWritten(DestFault),
    /// [`Watch::should_stop`] asked to stop: what was staged was published first, the record
    /// written and the disk closed. Run the job again to go on.
    Cancelled,
    /// No room left for the completion record, so nothing more can be published.
    NoSpaceForRecord,
    /// The target path names a file, or a component is not a valid name.
    BadTarget,
    /// The disk holds a valid record of this job id made from another source.
    RecordForOtherSource,
    /// The job folder holds a valid record of another job (whose id shares its first four
    /// bytes): choose another job id or target.
    FolderOfAnotherJob,
    /// The last flush or the close of the export disk failed: what was published before is
    /// in the report, but the disk may not be marked clean.
    CloseFailed(DestFault),
    /// The completion record would pass its limit (64 MiB: a job of several hundred thousand
    /// files); nothing more can be published. Split the export into smaller jobs.
    RecordTooLarge,
    /// The completion record just written read back differently: the disk does not keep what
    /// it is given. The batch it covered is not published and the record is removed.
    RecordUnverified,
    /// The job used every staging number (`99 999 999`): export again into a new target.
    StagingNumbersUsed,
}

impl Stop {
    /// The sentence the recovery console shows (KuraFS 6K-6a).
    pub fn message(&self) -> &'static str {
        match self {
            Stop::SourceLost(_) => "The disk the files are read from failed: the export stopped.",
            Stop::DestinationLost(_) => {
                "The export disk failed or was removed: nothing more was written to it."
            }
            Stop::DestinationDamaged => {
                "The export disk has damage, so nothing is written to it. Format it on another \
                 computer and export again."
            }
            Stop::ReadOnly => "The export disk was only checked: nothing was written to it.",
            Stop::RecordNotWritten(_) => {
                "The export's record could not be written (its folder is full or its name is \
                 taken): nothing more was published."
            }
            Stop::Cancelled => {
                "The export was stopped: what was copied so far is kept. Export again to go on."
            }
            Stop::NoSpaceForRecord => {
                "The export disk is full: nothing more can be published on it."
            }
            Stop::BadTarget => "The target folder names a file, or a name in it is not valid.",
            Stop::RecordForOtherSource => {
                "The export disk holds this export's record from another state of the pool: \
                 choose another target folder."
            }
            Stop::FolderOfAnotherJob => {
                "The target folder holds another export's folder of the same name: choose \
                 another target folder."
            }
            Stop::CloseFailed(_) => {
                "The export disk could not be closed cleanly: check it on another computer."
            }
            Stop::RecordTooLarge => {
                "This export has too many files for one record: export smaller folders."
            }
            Stop::RecordUnverified => {
                "The export disk does not keep what is written to it: use another disk."
            }
            Stop::StagingNumbersUsed => "This export cannot go on: export into a new folder.",
        }
    }
}

/// A file the job found and left where it is: it cannot prove it made it, so it never removes
/// or replaces it, and its name stays taken (a file planned there gets a numbered name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Left {
    /// Its directory below the target (the job folder's name for a file in it).
    pub dir: Vec<String>,
    pub name: String,
    pub why: LeftReason,
}

/// Why a file was left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeftReason {
    /// A file under a short name alone with the length and digest of an earlier run's copy
    /// named `of` (a cut inside its rename, then a checker, leave such a copy), or the user's
    /// own file with the same bytes.
    MaybeEarlierCopy { of: String },
    /// Half of a partial pair (the `.partial` without its `.damage.txt`, or the other way) of
    /// the source file `of`: it does not count as recovered, and the file is exported again.
    PairIncomplete { of: Vec<Vec<u8>> },
    /// A staging file in the job folder that the newest record does not identify.
    UnrecordedStaging,
    /// A record file in the job folder that does not decode.
    UnreadableRecord,
    /// A file on the disk the job had to read (to validate it, or to compare it with a lost
    /// copy) that does not read: its clusters do not add up. The disk then takes no writes
    /// ([`Stop::DestinationDamaged`]).
    Unreadable,
}

impl Left {
    /// The line 6K-6 shows.
    pub fn text(&self) -> String {
        let mut path = String::new();
        for c in &self.dir {
            path.push_str(c);
            path.push('/');
        }
        path.push_str(&self.name);
        match &self.why {
            LeftReason::MaybeEarlierCopy { of } => {
                alloc::format!("A copy that may be from an earlier run of {of} was left as {path}.")
            }
            LeftReason::PairIncomplete { .. } => alloc::format!(
                "{path} is half of an earlier partial copy and its damage report; it was left, \
                 does not count, and the file was copied again."
            ),
            LeftReason::Unreadable => alloc::format!(
                "{path} does not read (the disk is damaged there); it was left, and the disk \
                 takes no more writes. Format it on another computer and export again."
            ),
            LeftReason::UnrecordedStaging | LeftReason::UnreadableRecord => alloc::format!(
                "{path} in the export's own folder was left: it may be from an interrupted run."
            ),
        }
    }
}

/// What a running export tells its caller, and how it is cancelled (6K-6's menu and
/// `kura copy-out`). The defaults never stop and ignore progress.
pub trait Watch {
    /// Asked before each file and between chunks: true ends the job cleanly
    /// ([`Stop::Cancelled`]).
    fn should_stop(&mut self) -> bool {
        false
    }

    /// Told after each chunk and each file.
    fn progress(&mut self, _now: Progress) {}
}

/// How far a running export is: files attempted and source bytes read, of those planned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// What the user must know before exporting: what the destination drops, and who may read
/// what it keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Warnings {
    /// The destination keeps no owner or permissions: anyone who has the disk can read every
    /// exported file.
    pub unprotected: bool,
    /// Files to export that others could not read on the source.
    pub private_files: u64,
    /// Files to export that belong to an account other than the one exporting
    /// ([`Job::account`]).
    pub other_owners: u64,
    /// Times are kept in coarse steps (FAT: two seconds, local time, 1980 to 2107).
    pub coarse_times: bool,
}

impl Warnings {
    /// The private-data warning applies: some file was private, or belongs to someone else,
    /// on the source. On a destination that keeps owners and permissions (Kura) it applies
    /// too: they protect a file only where a system enforces them, and anyone who has the
    /// disk can read it with other tools (a 6K-4b ruling).
    pub fn private_data(&self) -> bool {
        self.private_files > 0 || self.other_owners > 0
    }

    /// The warning's text, for 6K-6 to show before it asks to go on.
    pub fn text(&self) -> String {
        let mut s = String::new();
        if self.unprotected {
            s.push_str(
                "The export disk keeps no owners or permissions: anyone who has it can read \
                 every exported file.",
            );
            if self.private_files > 0 {
                s.push_str(&alloc::format!(
                    " {} of the files are private on this system; on the disk, anyone who has \
                     it can read them.",
                    self.private_files
                ));
            }
        } else if self.private_data() {
            s.push_str(
                "The export disk keeps owners and permissions, but only a system that enforces \
                 them protects the files: anyone who has the disk can read every exported file \
                 with other tools.",
            );
            if self.private_files > 0 {
                s.push_str(&alloc::format!(
                    " {} of the files are private on this system.",
                    self.private_files
                ));
            }
        }
        if self.other_owners > 0 {
            s.push_str(&alloc::format!(
                " {} of the files belong to other accounts.",
                self.other_owners
            ));
        }
        if self.coarse_times {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str("Times are kept in two-second steps, as local time, between 1980 and 2107.");
        }
        s
    }
}

/// One file's line in the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileReport {
    /// Its source path ([`Selected::path`]).
    pub source: Vec<Vec<u8>>,
    /// Its final directory below the target, as written on the disk.
    pub dir: Vec<String>,
    /// Its final name (planned, when it was never published).
    pub name: String,
    /// What the mapping changed to make a valid name (`sumi_fat::name::change` bits, for the
    /// file's name and every directory above it); 0 when nothing.
    pub name_changes: u8,
    /// It, or a directory above it, got a collision-free numbered name.
    pub renamed: bool,
    pub outcome: Outcome,
}

/// What an export did, file by file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub files: Vec<FileReport>,
    /// Why the job stopped early, if it did; every file it did not reach is
    /// [`Outcome::NotAttempted`].
    pub stopped: Option<Stop>,
    pub warnings: Warnings,
    /// The generation of the last record written (0: none).
    pub record_generation: u64,
    /// Files found and left where they are ([`Left`]).
    pub left: Vec<Left>,
}

impl Report {
    /// Every file recovered and nothing stopped the job.
    pub fn complete(&self) -> bool {
        self.stopped.is_none() && self.files.iter().all(|f| f.outcome.recovered())
    }

    /// The mapping report: every file whose final path differs from its source path (a name
    /// changed to be valid, or a collision-free rename).
    pub fn mapping(&self) -> impl Iterator<Item = &FileReport> {
        self.files
            .iter()
            .filter(|f| f.renamed || f.name_changes != 0)
    }

    /// The number of files recovered (complete or partial, now or by an earlier run).
    pub fn recovered(&self) -> usize {
        self.files.iter().filter(|f| f.outcome.recovered()).count()
    }
}

/// Where a record entry stands: staged (recorded, not yet known to be renamed) or published
/// (renamed and flushed, or validated on the disk again).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Staged,
    Published,
}
