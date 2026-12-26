//! The Kura disk on the Mac (phase 10 stage 2, Task B1): `cargo xtask kura-image` makes one,
//! `cargo xtask kura-check` checks one, with the same library as the guest.
//! A new persistent disk normally waits for first administrator setup in
//! Sumi. Explicit development and disposable test disks receive account
//! files directly from xtask memory, never from a boot module (K-R6).
//! The desktop profile, independent of the accounts, selects applications.

use password_hash::rand_core::{OsRng, RngCore};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io::Read;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use sumi_kurafs::gpt::{self, KURA_POOL_TYPE};
use sumi_kurafs::{
    CheckReport, DirEntry, Disk, DiskError, Error, FormatOptions, Guid, Mode, NAMED_SYSTEM, ObjId,
    ObjKind, Owner, Partition, Pool, ROOT_OBJ, SECTOR, Stat, SystemError, TrialState, VolId,
    VolumeKind, staged_system_name,
};

/// The size of the Kura disk a boot and `kura-image` use: 128 MiB (phase 10 stage 4: a boot's
/// disk holds `/sys`, [`sync_sys`]).
pub const KURA_DISK_BYTES: u64 = 128 << 20;
/// The image for people, relative to the workspace root.
pub const KURA_IMAGE: &str = "target/sumi/kura.img";
fn guest_image(guest: crate::guest::Guest) -> &'static str {
    match guest {
        crate::guest::Guest::Arm => "target/sumi/aarch64/kura.img",
        crate::guest::Guest::X86 => KURA_IMAGE,
    }
}
/// What `kura-image --run` writes, relative to the workspace root: a disk of
/// [`RUN_DISK_BYTES`] to copy to [`RUN_DISK`] (or `run/aarch64/disk.img`), apart from the Kura
/// disk the boot checks use. `run` never makes a disk itself.
fn run_image(guest: crate::guest::Guest) -> &'static str {
    match guest {
        crate::guest::Guest::Arm => "target/sumi/aarch64/run-disk.img",
        crate::guest::Guest::X86 => "target/sumi/run-disk.img",
    }
}
/// The file `kura-image` writes and its size: the Kura disk, or with `--run` the run disk.
fn image_target(guest: crate::guest::Guest, run: bool) -> (&'static str, u64) {
    if run {
        (run_image(guest), RUN_DISK_BYTES)
    } else {
        (guest_image(guest), KURA_DISK_BYTES)
    }
}
/// The disk `cargo xtask run` keeps, relative to the current checkout.
pub const RUN_DISK: &str = "run/disk.img";
/// Sparse. Leave room for the entire desktop /sys in a single copy-on-write commit.
pub const RUN_DISK_BYTES: u64 = 512 << 20;

/// The system volumes of a new disk, in this order; each is owned by 0/0 with mode 0o755.
const SYSTEM_VOLUMES: [(&str, VolumeKind); 5] = [
    (NAMED_SYSTEM, VolumeKind::Sealed),
    ("usr", VolumeKind::File),
    ("applications", VolumeKind::File),
    ("etc", VolumeKind::File),
    ("var", VolumeKind::File),
];

/// The directories a new pool's `var` volume starts with, each owned by 0/0 with mode 0o755.
const VAR_DIRS: [&str; 3] = ["log", "state", "private"];

/// The directories of the volume `usr` (`/usr`, phase 10 stage 4), each owned by 0/0 with mode
/// 0o755, made when missing (by a new pool here, and by every `/sys` sync), parents first.
pub const USR_DIRS: &[&str] = &["local", "local/bin", "local/lib", "bin", "lib"];

/// `accountd`'s storage volume (`service/` and its name; phase 10 stage 3, Task 11), and its
/// root's owner and mode.
const ACCOUNTD_STORAGE: &str = "service/accountd";
const STORAGE_ROOT: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o700,
};
/// The owner and mode of `accountd`'s storage files.
const PRIVATE_FILE: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o600,
};
/// The owner and mode of `/etc`'s files.
const PUBLIC_FILE: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o644,
};

/// What a new disk is seeded with (phase 10 stage 3, decision C6): the accounts files of the
/// image it is booted with and its `console.conf` (`image::Image::seed`), so a first boot finds
/// `accountd`'s record in its storage and `/etc` filled. The accounts are made on the Mac for
/// the image's source and written only here (KuraFS 6M-2): no boot module holds them.
#[derive(Clone)]
pub struct Seed {
    pub accounts: crate::accounts::Files,
    pub console_conf: Vec<u8>,
    /// Validated bundle files relative to /applications, for new disks only.
    pub applications: Vec<crate::image::SysFile>,
    /// More files for the root of a new disk's `/etc`, `(name, bytes)`, each `0/0/0o644`
    /// (phase 11 milestone 3, Task 9). The login ramdisk's images have some
    /// ([`crate::image::login_etc_files`]: `net.conf` and `hosts` for `dnsd`'s guest check, and
    /// `models.toml` for `llmd`'s), and
    /// so has a run disk ([`run_etc_files`]: `models.toml` for `llmd`). Every other seed has
    /// none. A name is one path component and none of the files the seed writes there itself
    /// ([`SEED_ETC_NAMES`]).
    pub etc_files: Vec<(String, Vec<u8>)>,
}

/// The files of `/etc` a seed writes itself ([`write_record`], [`write_console_conf`]), which
/// [`Seed::etc_files`] may not name.
const SEED_ETC_NAMES: [&str; 3] = ["passwd", "group", "console.conf"];

/// A disk in a file on the Mac.
pub struct FileDisk {
    file: File,
    size: u64,
    writable: bool,
}

impl FileDisk {
    pub fn open(path: &Path, writable: bool) -> Result<FileDisk, String> {
        let file = File::options()
            .read(true)
            .write(writable)
            .open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let size = file
            .metadata()
            .map_err(|e| format!("cannot stat {}: {e}", path.display()))?
            .len();
        Ok(FileDisk {
            file,
            size,
            writable,
        })
    }

    fn check(&self, off: u64, len: usize) -> Result<(), DiskError> {
        let sector = SECTOR as u64;
        let len = len as u64;
        if !off.is_multiple_of(sector) || !len.is_multiple_of(sector) {
            return Err(DiskError::Unaligned);
        }
        match off.checked_add(len) {
            Some(end) if end <= self.size => Ok(()),
            _ => Err(DiskError::OutOfRange),
        }
    }
}

impl Disk for FileDisk {
    fn size(&self) -> u64 {
        self.size
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.check(off, buf.len())?;
        self.file.read_exact_at(buf, off).map_err(|_| DiskError::Io)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.check(off, buf.len())?;
        if !self.writable {
            return Err(DiskError::Io);
        }
        self.file.write_all_at(buf, off).map_err(|_| DiskError::Io)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.file.sync_data().map_err(|_| DiskError::Io)
    }
}

/// A pool on a file's Kura partition.
pub type KuraPool = Pool<Partition<FileDisk>>;

/// Why [`open_pool`] did not open a file's pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolError {
    /// No partition table or no Kura partition. This alone cannot establish blankness.
    NotKura(String),
    /// An incompatible revision or feature must never trigger maintenance replay.
    Unsupported(String),
    /// Anything else: the file did not open or read, or what looks like a Kura disk is damaged.
    Other(String),
}

impl std::fmt::Display for PoolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PoolError::NotKura(why) | PoolError::Unsupported(why) | PoolError::Other(why) => {
                f.write_str(why)
            }
        }
    }
}

impl From<PoolError> for String {
    fn from(e: PoolError) -> String {
        e.to_string()
    }
}

fn pool_partition(path: &Path, mode: Mode) -> Result<Partition<FileDisk>, PoolError> {
    let mut disk = FileDisk::open(path, mode == Mode::ReadWrite).map_err(PoolError::Other)?;
    let (start, len) = match gpt::find(&mut disk, &KURA_POOL_TYPE) {
        Ok(Some(found)) => found,
        Ok(None) => {
            let why = format!("{}: no Kura partition", path.display());
            return Err(PoolError::NotKura(why));
        }
        Err(e) => {
            let why = format!("{}: partition table: {e:?}", path.display());
            return Err(match e {
                gpt::GptError::NoGpt => PoolError::NotKura(why),
                gpt::GptError::Damaged | gpt::GptError::Disk(_) => PoolError::Other(why),
            });
        }
    };
    Partition::new(disk, start, len)
        .map_err(|e| PoolError::Other(format!("{}: Kura partition: {e:?}", path.display())))
}

/// Opens the pool of the Kura partition the file's GPT names.
pub fn open_pool(path: &Path, mode: Mode) -> Result<KuraPool, PoolError> {
    let part = pool_partition(path, mode)?;
    // A Kura partition may contain recoverable data even when both labels have been
    // lost or this build cannot read its format. Never turn either into a fresh pool.
    Pool::open(part, mode).map_err(|e| match e {
        sumi_kurafs::OpenError::Unsupported => PoolError::Unsupported(format!(
            "{}: Unsupported KuraFS revision or feature (reader revision {:#010x})",
            path.display(),
            sumi_kurafs::format::FORMAT_VERSION
        )),
        // Owner ruling Q10 (6L-1): never upgraded, never recreated here.
        sumi_kurafs::OpenError::PredatesInstallRecord => PoolError::Unsupported(format!(
            "{}: {e}. To recreate it, move it to a safe place first (copy off anything wanted \
             with a build from before 6L-1), then {RECREATE_AT_THIS_PATH}",
            path.display()
        )),
        _ => PoolError::Other(format!("{}: cannot open the pool: {e:?}", path.display())),
    })
}

/// The end of the way to recreate a disk the guest refuses, after "move it to a safe place
/// first": a pool from before the installation record (owner ruling Q10) and one whose record
/// names no default system (owner ruling 2026-12-19, [`no_default`]).
const RECREATE_AT_THIS_PATH: &str = "put a new pool at this path: `cargo xtask kura-image --run` \
     (add `--arch x86_64` or `--arch aarch64` for the intended disk) writes a run disk under target/sumi to copy here, \
     and a launch that makes its own disk makes a new one";

/// Why the host does not write a pool whose installation record names no default system: the
/// guest serves no system from it (owner ruling 2026-12-19, [`SystemError::NoDefault`];
/// since 6L-2b `kurafsd` stops such a pool before writing it and the boot goes to rescue: a
/// disk made before 6L-2, or one cut between [`make_image`]'s commit and its default), and how to
/// recreate it. Without the path, which the caller's line names.
fn no_default() -> String {
    format!(
        "{}. To recreate it, move it to a safe place first (copy off anything wanted; this \
         build still reads it), then {RECREATE_AT_THIS_PATH}",
        SystemError::NoDefault
    )
}

/// How many times [`sync_sys`] commits and tries one step again when the pool is full
/// (`NoSpace`): each commit lets go of what the steps before replaced, once no kept root holds
/// it (R18 shortens the keep to 4 commits under pressure).
pub const SYNC_RETRIES: u32 = 8;

/// What [`sync_sys`] did, in files (directories are not counted): `written` were made or
/// changed (bytes, mode or owner), `removed` were not in the list and are gone, `kept` were
/// as the list has them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub written: usize,
    pub removed: usize,
    pub kept: usize,
}

/// The owner and mode of `sys`'s root and of every directory in it.
const SYS_DIR: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};

/// Makes the volume `sys` of the Kura disk at `path` hold `files` and nothing else (phase 10
/// stage 4, Task 6; R92), on the Mac with the library (the serve crate refuses every change to
/// a sealed volume, so this is the one way in), the disk not in use. Every other volume is left
/// as it is: the owner's `run/disk.img` keeps its homes across a rebuild.
///
/// - `sys` is never made here any more: a pool without it has no default and is refused
///   below (the code that made one is unreachable since owner ruling 2026-12-19).
/// - What is not in the list goes first, which frees room for what follows: every file (or
///   anything else) of `sys` whose path is not one of `files`, and every directory no file of
///   the list lies in, once it is empty.
/// - Each file of the list whose bytes, mode and owner (`0/0`) are as listed is kept; any
///   other is made, or its owner and mode set, and its bytes, if they differ, rewritten
///   (`set_size`, then `write`: a new data generation, so a new version, R87). The
///   directories it lies in are made `0/0/0o755`. A file with two names is two files.
/// - [`USR_DIRS`] are made in `usr` where missing.
/// - One commit at the end.
///
/// A step the pool has no room for (`NoSpace`) commits and is tried again, up to
/// [`SYNC_RETRIES`] times for that step: each commit lets the blocks the steps before replaced
/// go once no kept root holds them.
pub fn sync_sys(
    path: &Path,
    files: &[crate::image::SysFile],
    now: u64,
) -> Result<SyncReport, String> {
    let mut pool = open_pool(path, Mode::ReadWrite)?;
    sync_pool(&mut pool, files, now, Scope::Build)
        .map_err(|e| format!("{}: /sys: {e}", path.display()))
}

/// What a sync may touch besides the files of `sys`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Build output: [`USR_DIRS`] are filled in, and a missing `sys` would be made (which
    /// [`host_may_write_sys`] refuses first: with no default the pool is refused, and a
    /// default must be `sys` itself).
    Build,
    /// A disk someone keeps: `sys` must be there, and nothing else is written.
    SysOnly,
}

/// What [`refresh_sys`] did to the disk.
#[derive(Debug, PartialEq, Eq)]
pub enum Refresh {
    /// No such file: nothing was made.
    Missing,
    /// The sealed `sys` was brought up to the list.
    Refreshed(SyncReport),
    /// The disk is not safe for the host to write; it was not opened for writing.
    Unsafe(String),
    /// The refresh could not finish (a full disk, say). Nothing was committed: the disk is as
    /// it was, and `sys` is still the old, whole one.
    Failed(String),
}

/// Brings the sealed `sys` of an existing run disk up to `files` before the guest starts, with
/// the caller holding the disk's lock and QEMU not running. Never makes, formats or replaces a
/// disk, never replays maintenance (only the guest's maintenance owner resumes a purge), and
/// changes no volume but `sys`, in one commit, or none if the pool is not dirty (a current
/// `sys` leaves it clean; a commit also runs one `step_work` drain step, as every commit does).
///
/// The disk is first opened read-only. Anything that open refuses (no file system, not a Kura
/// partition, a damaged table, a revision or feature this build cannot read, an active, torn
/// or unreadable purge guard) is [`Refresh::Unsafe`], and not one byte is written. A pool
/// without a sealed `sys` is unsafe too, and so is one that opens read-only but not for
/// writing (an unknown `ro_compat` bit, say). A degraded pool (a fault mark) is refreshed: it
/// boots normally, and the mark is left as it is.
///
/// All or nothing: the refresh never commits part way (no retries on a full disk, unlike a build,
/// and a new alias is a plain copy, because the engine's `clone_file` commits earlier work and each
/// batch; nothing else on this path commits). Any error after the read-write open drops the pool
/// uncommitted and returns [`Refresh::Failed`]. The pool is copy-on-write: what an unfinished sync
/// wrote went to free blocks that no committed root names, and a root only changes in the one final
/// commit, so the previous committed `sys` stays whole and reachable. A crash inside that last
/// commit is the pool's ordinary commit atomicity (two ring copies, the old root valid until the
/// new one is complete), the same as any guest commit. "Unchanged" means the committed state, not
/// every byte: a read-write open does what any read-write mount does outside a commit, such as
/// zeroing service-volume extents due for release (`release_kept`) and repairing a bad copy.
pub fn refresh_sys(path: &Path, files: &[crate::image::SysFile], now: u64) -> Refresh {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Refresh::Missing,
        Err(e) => return Refresh::Unsafe(format!("cannot inspect it: {e}")),
        Ok(_) => {}
    }
    let sealed = |pool: &mut KuraPool| {
        pool.volumes()
            .map_err(|e| format!("volumes: {e:?}"))?
            .iter()
            .any(|v| v.name == NAMED_SYSTEM && v.kind == VolumeKind::Sealed)
            .then_some(())
            .ok_or_else(|| "no sealed sys volume".to_string())
    };
    let plain = |e: PoolError| match e {
        PoolError::NotKura(_) => "it is not a Kura disk".to_string(),
        // The open's own text, without the path the launcher line already names: a pool
        // from before the installation record says how to recreate it (owner ruling Q10).
        PoolError::Unsupported(inner) => {
            let shown = format!("{}: ", path.display());
            inner.strip_prefix(&shown).unwrap_or(&inner).to_string()
        }
        // The inner text names what failed (a purge guard shows as damage at its fence
        // block); only a resumable purge is finished by the guest.
        PoolError::Other(inner) => format!(
            "the pool did not open cleanly ({inner}); if a purge was interrupted, the guest \
             finishes it and the next launch refreshes"
        ),
    };
    match open_pool(path, Mode::ReadOnly) {
        Err(e) => return Refresh::Unsafe(plain(e)),
        Ok(mut pool) => {
            if let Err(why) = sealed(&mut pool).and_then(|()| host_may_write_sys(&mut pool)) {
                return Refresh::Unsafe(why);
            }
        }
    }
    let mut pool = match open_pool(path, Mode::ReadWrite) {
        Ok(pool) => pool,
        Err(PoolError::Unsupported(_)) => {
            return Refresh::Unsafe(
                "this build can read it but not write it (a feature it cannot write)".to_string(),
            );
        }
        Err(e) => return Refresh::Unsafe(plain(e)),
    };
    match sync_pool(&mut pool, files, now, Scope::SysOnly) {
        Ok(report) => Refresh::Refreshed(report),
        // Dropped without a commit.
        Err(e) => Refresh::Failed(e),
    }
}

/// The interactive launchers' step, after [`lock_run_disk`] chose `selected` for `path`: refresh
/// `sys` on the disk if there is one and it is safe, and say what happened. A disk the host
/// will not write is still attached as found, so the guest (and recovery) meets it unchanged.
pub fn refresh_run_disk(
    guest: crate::guest::Guest,
    path: &Path,
    selected: Option<&Path>,
    files: Option<&[crate::image::SysFile]>,
) {
    let Some(files) = files else { return };
    if selected.is_none() {
        eprintln!("{}", no_run_disk_message(guest, path));
        return;
    }
    match refresh_sys(path, files, now_ns()) {
        Refresh::Missing => {}
        // A current `sys` keeps the log quiet.
        Refresh::Refreshed(r) if r.written == 0 && r.removed == 0 => {}
        Refresh::Refreshed(r) => eprintln!(
            "xtask: /sys refreshed ({} written, {} removed, {} kept)",
            r.written, r.removed, r.kept
        ),
        Refresh::Unsafe(why) => eprintln!(
            "xtask: {} attached as found, /sys NOT refreshed: {why}. This boot runs this \
             build's kernel with the old /sys",
            path.display()
        ),
        Refresh::Failed(why) => {
            eprintln!(
                "xtask: {} attached as found, /sys NOT refreshed and nothing committed ({why}). \
                 If the disk is too full, free space on it or replace it",
                path.display()
            );
            if committed_sys_empty(path) == Some(true) {
                eprintln!(
                    "xtask: /sys is empty. Normal startup needs /sys/etc/services.conf. \
                     Attaching the disk for recovery."
                );
            }
            if let Some(hint) = fs::metadata(path)
                .ok()
                .filter(|_| why.contains("NoSpace"))
                .and_then(|m| too_small_hint(guest, m.len()))
            {
                eprintln!("{hint}");
            }
        }
    }
}

/// Reopen after a failed refresh so the diagnostic reflects only committed data.
/// A read error is not evidence that the disk is empty.
fn committed_sys_empty(path: &Path) -> Option<bool> {
    let mut pool = open_pool(path, Mode::ReadOnly).ok()?;
    let sys = pool.volume(NAMED_SYSTEM).ok()??;
    let page = pool.read_dir(sys, ROOT_OBJ, 0, 1).ok()?;
    Some(page.entries.is_empty() && page.next.is_none())
}

/// Qualify the replacement advice from [`keep_image`] with the selected
/// architecture and staging path. A plain `kura-image --fresh` could
/// replace a different disk.
fn own_replace_hint(error: &str, guest: crate::guest::Guest, run: bool) -> String {
    error.replace(
        "cargo xtask kura-image --f",
        &format!(
            "cargo xtask --arch {} kura-image {}--f",
            guest.name(),
            if run { "--run " } else { "" }
        ),
    )
}

/// What `run` prints when there is no run disk at `path`.
fn no_run_disk_message(guest: crate::guest::Guest, path: &Path) -> String {
    format!(
        "xtask: no run disk at {}: none attached. Make one with `cargo xtask --arch {} kura-image --run` \
         and copy {} there",
        path.display(),
        guest.name(),
        run_image(guest)
    )
}

/// After a failed refresh: a disk of `len` bytes, smaller than a run disk (such as the Kura
/// disk copied into place), may simply be too small for this build's `/sys`.
fn too_small_hint(guest: crate::guest::Guest, len: u64) -> Option<String> {
    (len < RUN_DISK_BYTES).then(|| {
        format!(
            "xtask: the disk is {} MiB and a run disk is meant to be {} MiB: move it to a safe \
             place, make one with `cargo xtask --arch {} kura-image --run` and copy {} there",
            len >> 20,
            RUN_DISK_BYTES >> 20,
            guest.name(),
            run_image(guest)
        )
    })
}

/// Compare the sealed image after an automated boot without issuing any
/// writes, even when the guest left a broken image behind.
pub(crate) fn check_sys_files(path: &Path, files: &[crate::image::SysFile]) -> Result<(), String> {
    let mut pool = open_pool(path, Mode::ReadOnly)?;
    let sys = pool
        .volume(NAMED_SYSTEM)
        .map_err(|e| format!("{e:?}"))?
        .ok_or("missing sys")?;
    let mut reader = Sync {
        pool: &mut pool,
        sys,
        now: 0,
        report: SyncReport::default(),
        retries: 0,
    };
    for file in files {
        let path = &file.path;
        let mut obj = ROOT_OBJ;
        for name in path.split('/') {
            obj = reader
                .pool
                .lookup(sys, obj, name.as_bytes())
                .map_err(|e| format!("{path}: {e:?}"))?
                .ok_or_else(|| format!("{path}: missing"))?;
        }
        let st = reader
            .pool
            .stat(sys, obj)
            .map_err(|e| format!("{path}: {e:?}"))?;
        if (st.uid, st.gid, st.mode) != (0, 0, u32::from(file.mode))
            || st.size != file.data.len() as u64
            || reader.read(path, obj)? != file.data
        {
            return Err(format!("{path}: /sys changed across boot"));
        }
    }
    if !pool.check().map_err(|e| format!("{e:?}"))?.is_clean() {
        return Err("unclean disk after boot".into());
    }
    Ok(())
}

/// [`sync_sys`] on an open pool.
fn sync_pool<D: Disk>(
    pool: &mut Pool<D>,
    files: &[crate::image::SysFile],
    now: u64,
    scope: Scope,
) -> Result<SyncReport, String> {
    let (listed, dirs) = listed_paths(files)?;
    host_may_write_sys(pool)?;
    let sys = if scope == Scope::SysOnly {
        pool.volume(NAMED_SYSTEM)
            .map_err(|e| format!("volumes: {e:?}"))?
            .ok_or("no sys volume")?
    } else {
        sys_volume(pool, now)?
    };
    let mut sync = Sync {
        pool,
        sys,
        now,
        report: SyncReport::default(),
        retries: if scope == Scope::SysOnly {
            0
        } else {
            SYNC_RETRIES
        },
    };
    sync.remove_unlisted(ROOT_OBJ, "", &listed, &dirs)?;
    let mut made_dirs = BTreeMap::new();
    // Resolve the two SameAs pairs independently of input order.
    for file in files.iter().filter(|f| f.same_as().is_none()) {
        sync.put(file, None, &mut made_dirs)?;
    }
    for file in files.iter().filter(|f| f.same_as().is_some()) {
        let source = file
            .same_as()
            .filter(|path| listed.get(path).is_some_and(|src| src.data == file.data))
            // `clone_file` commits all earlier work and each batch, so a refresh (one commit
            // or none) makes a new alias a plain copy: a file with two names is two files.
            .filter(|_| scope == Scope::Build);
        sync.put(file, source, &mut made_dirs)?;
    }
    if scope == Scope::Build {
        make_usr_dirs_retrying(sync.pool, now, SYNC_RETRIES)?;
    }
    let report = sync.report;
    // A refresh of a current `sys` changes nothing and must not use a ring slot.
    if scope == Scope::Build || pool.dirty() {
        pool.commit(now).map_err(|e| format!("commit: {e:?}"))?;
    }
    Ok(report)
}

/// The files of a `sys` list by path, and the directories they lie in; a path listed twice,
/// or listed as a file and holding files, is refused.
type Listed<'a> = (
    BTreeMap<&'a str, &'a crate::image::SysFile>,
    BTreeSet<&'a str>,
);

fn listed_paths(files: &[crate::image::SysFile]) -> Result<Listed<'_>, String> {
    let mut listed = BTreeMap::new();
    let mut dirs = BTreeSet::new();
    for file in files {
        if listed.insert(file.path.as_str(), file).is_some() {
            return Err(format!("{} is listed twice", file.path));
        }
        let mut at = file.path.as_str();
        while let Some((dir, _)) = at.rsplit_once('/') {
            dirs.insert(dir);
            at = dir;
        }
    }
    if let Some(both) = listed.keys().find(|path| dirs.contains(*path)) {
        return Err(format!("{both} is listed as a file and holds files"));
    }
    Ok((listed, dirs))
}

/// KuraFS 6L-2 (recovery spec "Selections across rewind": a trial needs a retained system
/// pinned through the decision and an independently bootable previous default, and "normal
/// startup must not replace either with a host refresh"): the host writes the volume `sys` in
/// place only while no trial is armed or consumed and `sys` is the system a normal start
/// serves, the record's default. Anything else is refused before a byte is written; a new
/// system goes next to it instead ([`stage_system`]).
///
/// A record with no default is refused with the way to recreate the disk ([`no_default`]):
/// the guest is to serve nothing from such a pool (owner ruling 2026-12-19; kurafsd enforces
/// it from 6L-2b), so refreshing its `sys` would only feed a disk that must be recreated. Every disk today's [`make_image`] finishes
/// names `sys` the default, so the launch refresh (owner ruling Q1) goes ahead on those. As a
/// consequence a build sync never makes a missing `sys` either: with no default it is refused
/// here first, and with one, `sys` is the default and exists.
fn host_may_write_sys<D: Disk>(pool: &mut Pool<D>) -> Result<(), String> {
    let Some(record) = pool.install_record() else {
        return Ok(());
    };
    match record.trial {
        TrialState::None => {}
        TrialState::Armed(t) => {
            return Err(format!(
                "the trial system {} is armed: sys stays as it is until the trial is decided",
                staged_system_name(&t)
            ));
        }
        TrialState::Consumed(t) => {
            return Err(format!(
                "the trial system {} was started and is not decided yet (kept or replaced): \
                 sys stays as it is",
                staged_system_name(&t)
            ));
        }
    }
    let Some(default) = record.default_system else {
        return Err(no_default());
    };
    let sys = pool
        .volumes()
        .map_err(|e| format!("volumes: {e:?}"))?
        .into_iter()
        .find(|v| v.name == NAMED_SYSTEM)
        .map(|v| v.uuid);
    if sys != Some(default) {
        return Err(format!(
            "the default system is {}, not the volume sys: sys is left as it is",
            staged_system_name(&default)
        ));
    }
    Ok(())
}

/// What [`stage_system`] made: the new sealed system volume's uuid and name, and its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub uuid: Guid,
    pub name: String,
    pub report: SyncReport,
}

/// KuraFS 6L-2: writes a new sealed system volume holding `files` next to the current one, on
/// the Mac with the disk not in use, without touching `sys`, any other volume or the
/// installation record: the default stays what it was, and the new system is only retained.
/// It is named after its fresh uuid ([`staged_system_name`]: `system/<32 hex>`), its root and
/// directories `0/0/0o755`, each file `0/0` with its listed mode; a file with two names is two
/// files.
///
/// All or nothing, like [`refresh_sys`]: one commit at the end, no retries on a full disk, no
/// clones (`clone_file` commits earlier work); any error drops the pool uncommitted, so no
/// half-written system is ever committed for a later trial to select. Selecting it (a trial,
/// `kura system keep`) is not done here.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "6L-2 builds staging; the trial boot (6L-3) and kurafsd (6L-2b) select it"
    )
)]
pub fn stage_system(
    path: &Path,
    files: &[crate::image::SysFile],
    now: u64,
) -> Result<Staged, String> {
    let mut pool = open_pool(path, Mode::ReadWrite)?;
    stage_pool(&mut pool, files, now, random16())
        .map_err(|e| format!("{}: staged system: {e}", path.display()))
}

/// [`stage_system`] on an open pool, the new volume's uuid `uuid`.
#[cfg_attr(not(test), expect(dead_code, reason = "see stage_system"))]
fn stage_pool<D: Disk>(
    pool: &mut Pool<D>,
    files: &[crate::image::SysFile],
    now: u64,
    uuid: Guid,
) -> Result<Staged, String> {
    listed_paths(files)?;
    let name = staged_system_name(&uuid);
    let vol = pool
        .create_volume(&name, uuid, VolumeKind::Sealed, SYS_DIR, now)
        .map_err(|e| format!("volume {name}: {e:?}"))?;
    let mut sync = Sync {
        pool,
        sys: vol,
        now,
        report: SyncReport::default(),
        retries: 0,
    };
    let mut made = BTreeMap::new();
    for file in files {
        sync.put(file, None, &mut made)?;
    }
    let report = sync.report;
    // The one commit, after every check and write: an error above returns with nothing
    // committed. Nothing here writes the installation record (only its own operations do),
    // which `staging_leaves_the_default_its_bytes_and_every_volume_unchanged` checks.
    pool.commit(now).map_err(|e| format!("commit: {e:?}"))?;
    Ok(Staged { uuid, name, report })
}

/// Format a new raw installation disk on the handle created exclusively
/// for this build. Unlike a boot disk it has no GPT, account seed, default
/// system or service volumes. The only volume holds `manifest` and `sys/`.
pub(super) fn write_install(
    file: File,
    manifest: Vec<u8>,
    files: &[crate::image::SysFile],
) -> Result<(), String> {
    use crate::image::SysFile;
    use sumi_install::{MEDIA_CONTENT, MEDIA_MANIFEST, MEDIA_VOLUME};

    file.set_len(KURA_DISK_BYTES).map_err(|e| e.to_string())?;
    let disk = FileDisk {
        file,
        size: KURA_DISK_BYTES,
        writable: true,
    };
    let now = now_ns();
    let options = FormatOptions {
        pool_uuid: random16(),
        device_uuid: random16(),
        install_uuid: random16(),
        now_ns: now,
    };
    let mut pool = Pool::format(disk, &options).map_err(|e| format!("format: {e:?}"))?;
    let vol = pool
        .create_volume(MEDIA_VOLUME, random16(), VolumeKind::File, SYS_DIR, now)
        .map_err(|e| format!("install volume: {e:?}"))?;
    // A desktop build can exhaust the per-transaction reservation even
    // when the disk has plenty of free blocks. Use the same bounded commit
    // and retry policy as a build of sys. No intermediate root may carry
    // the manifest, so an interrupted copy cannot be offered as media.
    let mut sync = Sync {
        pool: &mut pool,
        sys: vol,
        now,
        report: SyncReport::default(),
        retries: SYNC_RETRIES,
    };
    let mut made = BTreeMap::new();
    for src in files {
        let payload = SysFile {
            path: format!("{MEDIA_CONTENT}/{}", src.path),
            ..src.clone()
        };
        sync.put(&payload, None, &mut made)?;
    }
    sync.pool
        .commit(now)
        .map_err(|e| format!("commit payload: {e:?}"))?;
    // Publish the manifest as a single final commit. Never make even
    // its name visible in a root with missing or partial contents.
    sync.retries = 0;
    let header = SysFile {
        path: MEDIA_MANIFEST.into(),
        mode: 0o644,
        data: manifest,
    };
    sync.put(&header, None, &mut made)?;
    pool.commit(now).map_err(|e| format!("commit: {e:?}"))?;
    Ok(())
}

/// The volume `sys`, made (sealed, root `0/0/0o755`) if the pool has none; an error if the
/// pool's `sys` is not sealed.
fn sys_volume<D: Disk>(pool: &mut Pool<D>, now: u64) -> Result<VolId, String> {
    let found = pool
        .volumes()
        .map_err(|e| format!("volumes: {e:?}"))?
        .into_iter()
        .find(|v| v.name == NAMED_SYSTEM);
    match found {
        Some(v) if v.kind == VolumeKind::Sealed => Ok(v.id),
        Some(v) => Err(format!(
            "the volume {NAMED_SYSTEM} is {:?}, not sealed: left as it is",
            v.kind
        )),
        None => retried(pool, now, SYNC_RETRIES, |pool, _| {
            pool.create_volume(NAMED_SYSTEM, random16(), VolumeKind::Sealed, SYS_DIR, now)
        })
        .map_err(|e| format!("volume {NAMED_SYSTEM}: {e:?}")),
    }
}

/// Runs `step` on `pool`; while it finds no room (`NoSpace`), commits and runs it again, at
/// most `retries` times. The flag marks the final attempt for diagnostics.
fn retried<D: Disk, T>(
    pool: &mut Pool<D>,
    now: u64,
    retries: u32,
    mut step: impl FnMut(&mut Pool<D>, bool) -> Result<T, Error>,
) -> Result<T, Error> {
    let mut tries = 0;
    loop {
        match step(pool, tries == retries) {
            Err(Error::NoSpace) if tries < retries => {
                pool.commit(now)?;
                tries += 1;
            }
            r => return r,
        }
    }
}

/// A sync of `sys` under way ([`sync_pool`]).
struct Sync<'a, D: Disk> {
    pool: &'a mut Pool<D>,
    sys: VolId,
    now: u64,
    report: SyncReport,
    /// How often a step that finds no room commits and tries again: [`SYNC_RETRIES`] for a
    /// build, none for a refresh (which commits once, at the end, or not at all).
    retries: u32,
}

impl<D: Disk> Sync<'_, D> {
    /// [`retried`] with the sync's pool, time and retries; `what` names the step in the error.
    fn step<T>(
        &mut self,
        what: &str,
        mut step: impl FnMut(&mut Pool<D>) -> Result<T, Error>,
    ) -> Result<T, String> {
        retried(self.pool, self.now, self.retries, |p, _| step(p))
            .map_err(|e| format!("{what}: {e:?}"))
    }

    /// Every entry of directory `dir`.
    fn entries(&mut self, dir: ObjId, at: &str) -> Result<Vec<DirEntry>, String> {
        let mut entries = Vec::new();
        let mut start = 0;
        loop {
            let page = self
                .pool
                .read_dir(self.sys, dir, start, 256)
                .map_err(|e| format!("{at}/: {e:?}"))?;
            entries.extend(page.entries);
            match page.next {
                Some(next) => start = next,
                None => return Ok(entries),
            }
        }
    }

    /// Removes from directory `dir` (at the path `at`, "" for the root) every file that is not
    /// `listed` and every directory that is not in `dirs`, after what is in it.
    fn remove_unlisted(
        &mut self,
        dir: ObjId,
        at: &str,
        listed: &BTreeMap<&str, &crate::image::SysFile>,
        dirs: &BTreeSet<&str>,
    ) -> Result<(), String> {
        for entry in self.entries(dir, at)? {
            let name = String::from_utf8_lossy(&entry.name);
            let path = if at.is_empty() {
                name.into_owned()
            } else {
                format!("{at}/{name}")
            };
            // A name that is not UTF-8 is never listed: its lossy path is only for messages.
            let utf8 = std::str::from_utf8(&entry.name).is_ok();
            if entry.kind == ObjKind::Dir {
                self.remove_unlisted(entry.obj, &path, listed, dirs)?;
                if utf8 && dirs.contains(path.as_str()) {
                    continue;
                }
            } else if utf8 && listed.contains_key(path.as_str()) {
                continue;
            } else {
                self.report.removed += 1;
            }
            let (sys, now) = (self.sys, self.now);
            self.step(&format!("remove {path}"), |pool| {
                pool.unlink(sys, dir, &entry.name, now)
            })?;
        }
        Ok(())
    }

    /// The directory `path` of `sys` ("" is the root), made with its parents where missing
    /// and set to `0/0/0o755` where it is not; `made` remembers those already seen.
    fn dir(&mut self, path: &str, made: &mut BTreeMap<String, ObjId>) -> Result<ObjId, String> {
        if path.is_empty() {
            return Ok(ROOT_OBJ);
        }
        if let Some(&obj) = made.get(path) {
            return Ok(obj);
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = self.dir(parent, made)?;
        let (sys, now) = (self.sys, self.now);
        let found = self
            .pool
            .lookup(sys, parent, name.as_bytes())
            .map_err(|e| format!("{path}: {e:?}"))?;
        let obj = match found {
            Some(obj) => {
                let st = self
                    .pool
                    .stat(sys, obj)
                    .map_err(|e| format!("{path}: {e:?}"))?;
                self.set_owner(path, obj, &st, SYS_DIR.mode)?;
                obj
            }
            None => self.step(path, |pool| {
                pool.create(sys, parent, name.as_bytes(), ObjKind::Dir, SYS_DIR, now)
            })?,
        };
        made.insert(path.to_string(), obj);
        Ok(obj)
    }

    /// Sets the owner of object `obj` (at `path`, stat `st`) to `0/0` and its mode to `mode`
    /// where they differ; whether it changed anything.
    fn set_owner(&mut self, path: &str, obj: ObjId, st: &Stat, mode: u32) -> Result<bool, String> {
        let (sys, now) = (self.sys, self.now);
        let mut changed = false;
        if (st.uid, st.gid) != (0, 0) {
            self.step(path, |pool| pool.set_owner(sys, obj, 0, 0, now))?;
            changed = true;
        }
        if st.mode != mode {
            self.step(path, |pool| pool.set_mode(sys, obj, mode, now))?;
            changed = true;
        }
        Ok(changed)
    }

    /// Makes `file` of `sys` as listed, its directories with it ([`Sync::dir`]).
    fn put(
        &mut self,
        file: &crate::image::SysFile,
        same_as: Option<&str>,
        made: &mut BTreeMap<String, ObjId>,
    ) -> Result<(), String> {
        let path = file.path.as_str();
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = self.dir(parent, made)?;
        let (sys, now) = (self.sys, self.now);
        let mode = u32::from(file.mode);
        let found = self
            .pool
            .lookup(sys, parent, name.as_bytes())
            .map_err(|e| format!("{path}: {e:?}"))?;
        let (obj, same) = match found {
            Some(obj) => {
                let st = self
                    .pool
                    .stat(sys, obj)
                    .map_err(|e| format!("{path}: {e:?}"))?;
                let same = st.size == file.data.len() as u64 && self.read(path, obj)? == file.data;
                let owned = self.set_owner(path, obj, &st, mode)?;
                if same && !owned {
                    self.report.kept += 1;
                    return Ok(());
                }
                (obj, same)
            }
            None => {
                let owner = Owner { mode, ..SYS_DIR };
                // Existing aliases above keep their own IDs and version history.
                if let Some((folder, leaf)) = same_as.and_then(|s| s.rsplit_once('/')) {
                    let dir = self.dir(folder, made)?;
                    let src = self
                        .pool
                        .lookup(sys, dir, leaf.as_bytes())
                        .map_err(|e| format!("{path}: {e:?}"))?
                        .ok_or_else(|| format!("{path}: missing alias source"))?;
                    self.step(path, |pool| {
                        pool.clone_file(sys, src, parent, name.as_bytes(), owner, now)
                    })?;
                    self.report.written += 1;
                    return Ok(());
                }
                let obj = self.step(path, |pool| {
                    pool.create(sys, parent, name.as_bytes(), ObjKind::File, owner, now)
                })?;
                (obj, file.data.is_empty())
            }
        };
        if !same {
            let len = file.data.len() as u64;
            self.step(path, |pool| pool.set_size(sys, obj, len, now))?;
            let mut blocked = false;
            retried(self.pool, now, self.retries, |pool, last| {
                pool.write_with_rewind_check(
                    sys,
                    obj,
                    0,
                    &file.data,
                    now,
                    last.then_some(&mut blocked),
                )
            })
            .map_err(|e| {
                if e == Error::NoSpace && blocked {
                    format!(
                        "{path}: NoSpace. Retained pool rewind points hold space this write needs. \
                         Named snapshots are separate."
                    )
                } else {
                    format!("{path}: {e:?}")
                }
            })?;
        }
        self.report.written += 1;
        Ok(())
    }

    /// The bytes of file `obj` (at `path`).
    fn read(&mut self, path: &str, obj: ObjId) -> Result<Vec<u8>, String> {
        let size = self
            .pool
            .stat(self.sys, obj)
            .map_err(|e| format!("{path}: {e:?}"))?
            .size;
        let size = usize::try_from(size).map_err(|_| format!("{path}: too big"))?;
        let mut data = vec![0u8; size];
        let mut done = 0;
        while done < size {
            let n = self
                .pool
                .read(self.sys, obj, done as u64, &mut data[done..])
                .map_err(|e| format!("{path}: {e:?}"))?;
            if n == 0 {
                return Err(format!("{path}: shorter than its size"));
            }
            done += n;
        }
        Ok(data)
    }
}

/// What `make_image` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    Made,
    Kept,
}

/// A failed entropy source must abort set admission.
pub(crate) fn snapshot_guid() -> Result<sumi_kurafs::Guid, sumi_kurafs::Error> {
    let mut id = [0; 16];
    OsRng
        .try_fill_bytes(&mut id)
        .map_err(|_| sumi_kurafs::Error::Invalid)?;
    Ok(id)
}

fn random16() -> [u8; 16] {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b
}

/// Whether every byte of the file is zero.
pub(super) fn all_zero(path: &Path) -> Result<bool, String> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            return Ok(true);
        }
        if buf.iter().take(n).any(|&b| b != 0) {
            return Ok(false);
        }
    }
}

/// Initial contents for a newly formatted disk. Only the account choice
/// selects a fresh installation or an immediate provisioning boundary.
#[derive(Clone, Copy)]
enum Provision<'a> {
    /// Seed the accounts directly and mark their committed root provisioned.
    Seed(&'a Seed),
    /// Leave account storage absent. On a normal writable boot `logind` and
    /// `accountd` complete first administrator setup before login (K-R7).
    FirstBoot {
        console_conf: &'a [u8],
        applications: &'a [crate::image::SysFile],
        /// As [`Seed::etc_files`].
        etc_files: &'a [(String, Vec<u8>)],
    },
}

/// [`make_image_as`] for a development or test pool, seeded with `seed` and marked
/// provisioned ([`Provision::Seed`]).
pub fn make_image(
    path: &Path,
    bytes: u64,
    fresh: bool,
    now_ns: u64,
    seed: &Seed,
) -> Result<Made, String> {
    make_image_as(path, bytes, fresh, now_ns, Provision::Seed(seed))
}

/// Only the designated image may be initialized. A symlink (even a
/// dangling one) or another hard link could name a different launch's
/// disk under a different lock. Ordinary boots still use [`lock_run_disk`].
fn image_target_info(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() && info.nlink() == 1 => Ok(Some(info)),
        Ok(_) => Err(format!(
            "{} must be a regular file without links",
            path.display()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot inspect {}: {e}", path.display())),
    }
}

/// Check an existing image before consulting any seed or building Edit.
/// Only an explicit `--first-boot` requires a new disk. The default for
/// `--run` describes creation and cannot reset an established installation.
/// A missing partition table is not proof that replacement is safe.
fn keep_image(path: &Path, require_new: bool) -> Result<bool, String> {
    let replace = if require_new {
        "cargo xtask kura-image --first-boot --fresh"
    } else {
        "cargo xtask kura-image --fresh"
    };
    match open_pool(path, Mode::ReadOnly) {
        Ok(_) if require_new => Err(format!(
            "{} is a Kura disk already: a first-boot disk replaces it only with {replace}",
            path.display()
        )),
        Ok(pool)
            if pool
                .install_record()
                .is_some_and(|r| r.default_system.is_none()) =>
        {
            Err(format!("{}: {}", path.display(), no_default()))
        }
        Ok(_) => Ok(true),
        Err(PoolError::Unsupported(why) | PoolError::Other(why)) => Err(why),
        Err(PoolError::NotKura(_)) if all_zero(path)? => Ok(false),
        Err(PoolError::NotKura(_)) => Err(format!(
            "{} is not a Kura disk: {replace} replaces it",
            path.display()
        )),
    }
}

/// Makes the Kura disk at `path`: `bytes` long, a GPT with one pool partition, the system
/// volumes, the accounts or the fresh state of `provision`, one commit, then `sys` named the
/// default system in the installation record (KuraFS 6L-2), and, for a seeded pool, its
/// provisioning marked complete (KuraFS 6M-3: the boundary is the commit that holds the
/// accounts, and no writable rewind goes below it). An existing Kura disk is kept (`fresh` false),
/// unseeded, unless its record names no default system: the guest is to serve nothing from
/// it (owner ruling 2026-12-19; kurafsd from 6L-2b), so it is refused with the way to recreate it, and left as it
/// is. For a first-boot disk ([`Provision::FirstBoot`]) an existing Kura disk is never kept:
/// it is refused, and only `fresh` replaces it. A file that is not a Kura disk and not all
/// zeros is refused, and only `fresh` replaces it; each refusal names the command for the
/// kind of disk asked for. So is a [`Seed::etc_files`] that names a file it may not
/// ([`check_etc_files`]), before the file at `path` is touched.
///
/// A cut between the commit and the default leaves such a disk, unservable: a later
/// `make_image` without `fresh`, [`sync_sys`] and [`refresh_sys`] all refuse it with that way
/// to recreate it. A cut between the default and the mark leaves a seeded pool with its
/// accounts and no boundary, which its first boot marks (`accountd`, KuraFS 6M-3b).
fn make_image_as(
    path: &Path,
    bytes: u64,
    fresh: bool,
    now_ns: u64,
    provision: Provision<'_>,
) -> Result<Made, String> {
    let (console_conf, applications, etc_files) = match provision {
        Provision::Seed(seed) => (
            seed.console_conf.as_slice(),
            seed.applications.as_slice(),
            seed.etc_files.as_slice(),
        ),
        Provision::FirstBoot {
            console_conf,
            applications,
            etc_files,
        } => (console_conf, applications, etc_files),
    };
    check_etc_files(etc_files)?;
    let previous = image_target_info(path)?;
    if !fresh
        && previous.is_some()
        && keep_image(path, matches!(provision, Provision::FirstBoot { .. }))?
    {
        return Ok(Made::Kept);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    // Never truncate on open. Create a missing file exclusively or
    // verify the opened file is still the one approved above, then
    // format through that same descriptor.
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(previous.is_none())
        .open(path)
        .map_err(|e| format!("cannot prepare {}: {e}", path.display()))?;
    if let Some(old) = previous {
        let new = file
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if new.dev() != old.dev() || new.ino() != old.ino() || new.nlink() != 1 {
            return Err(format!("{} changed during image creation", path.display()));
        }
        file.set_len(0)
            .map_err(|e| format!("cannot clear {}: {e}", path.display()))?;
    }
    file.set_len(bytes)
        .map_err(|e| format!("cannot size {}: {e}", path.display()))?;
    let fail = |what: &str, e: &dyn std::fmt::Debug| format!("{}: {what}: {e:?}", path.display());
    let mut disk = FileDisk {
        file,
        size: bytes,
        writable: true,
    };
    let (start, len) = gpt::write_one(&mut disk, &KURA_POOL_TYPE, random16(), random16())
        .map_err(|e| fail("partition table", &e))?;
    let part = Partition::new(disk, start, len).map_err(|e| fail("Kura partition", &e))?;
    let options = FormatOptions {
        pool_uuid: random16(),
        device_uuid: random16(),
        install_uuid: random16(),
        now_ns,
    };
    let mut pool = match provision {
        Provision::Seed(_) => Pool::format(part, &options),
        Provision::FirstBoot { .. } => Pool::format_fresh_install(part, &options),
    }
    .map_err(|e| fail("format", &e))?;
    let root = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    let mut sys = None;
    for (name, kind) in SYSTEM_VOLUMES {
        let uuid = random16();
        pool.create_volume(name, uuid, kind, root, now_ns)
            .map_err(|e| fail(&format!("volume {name}"), &e))?;
        if name == NAMED_SYSTEM {
            sys = Some(uuid);
        }
    }
    let var = pool
        .volume("var")
        .map_err(|e| fail("volume var", &e))?
        .ok_or_else(|| fail("volume var", &"missing"))?;
    for name in VAR_DIRS {
        pool.create(var, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, root, now_ns)
            .map_err(|e| fail(&format!("var/{name}"), &e))?;
    }
    make_usr_dirs(&mut pool, now_ns).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Provision::Seed(seed) = provision {
        write_record(&mut pool, &seed.accounts, now_ns)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    // These are installation files. Neither first administrator setup nor
    // a later system refresh may restore a removed or customized one. Which
    // files for `/etc` a disk has is its maker's choice: a first boot must
    // never get the login and Doom tests' private DNS fixtures.
    write_console_conf(&mut pool, console_conf, now_ns)
        .and_then(|()| write_etc_files(&mut pool, etc_files, now_ns))
        .and_then(|()| write_applications(&mut pool, applications, now_ns))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    pool.commit(now_ns).map_err(|e| fail("commit", &e))?;
    // KuraFS 6L-2: the record names `sys` the default system (a committed sealed volume, so
    // after the commit). A cut before this leaves a disk with no default, which the guest is
    // to serve nothing from (owner ruling 2026-12-19; kurafsd from 6L-2b) and the host
    // refuses: it must be recreated.
    let sys = sys.ok_or_else(|| fail("volume sys", &"missing"))?;
    pool.set_default_system(sys)
        .map_err(|e| fail("default system", &e))?;
    // KuraFS 6M-3: the completion evidence of a seeded pool, at the commit above, which holds
    // its accounts. A first-boot pool stays fresh until its console makes the administrator.
    if let Provision::Seed(_) = provision {
        pool.mark_provisioned()
            .map_err(|e| fail("provisioning boundary", &e))?;
    }
    Ok(Made::Made)
}

/// Write `etc/console.conf` (0/0/0644) for either account choice.
fn write_console_conf<D: Disk>(
    pool: &mut Pool<D>,
    console_conf: &[u8],
    now_ns: u64,
) -> Result<(), String> {
    let etc = etc_volume(pool)?;
    let file = NewFile {
        vol: etc,
        at: "etc",
        name: "console.conf",
        data: console_conf,
        owner: PUBLIC_FILE,
    };
    write_files(pool, [file], now_ns)
}

/// The volume `etc` of a new pool.
fn etc_volume<D: Disk>(pool: &mut Pool<D>) -> Result<VolId, String> {
    pool.volume("etc")
        .map_err(|e| format!("volume etc: {e:?}"))?
        .ok_or_else(|| "volume etc: missing".to_string())
}

/// A file [`write_files`] makes at the root of a new pool's volume.
struct NewFile<'a> {
    vol: VolId,
    /// The volume's name, for errors.
    at: &'a str,
    name: &'a str,
    data: &'a [u8],
    owner: Owner,
}

/// Creates each file at its volume's root and writes its bytes. Not committed.
fn write_files<'a, D: Disk>(
    pool: &mut Pool<D>,
    files: impl IntoIterator<Item = NewFile<'a>>,
    now_ns: u64,
) -> Result<(), String> {
    for NewFile {
        vol,
        at,
        name,
        data,
        owner,
    } in files
    {
        let obj = pool
            .create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::File, owner, now_ns)
            .map_err(|e| format!("{at}/{name}: {e:?}"))?;
        pool.write(vol, obj, 0, data, now_ns)
            .map_err(|e| format!("{at}/{name}: {e:?}"))?;
    }
    Ok(())
}

/// Makes each of [`USR_DIRS`] that is missing in the volume `usr`, a directory `0/0/0o755`
/// (phase 10 stage 4); one that is there is left as it is. Not committed.
pub fn make_usr_dirs<D: Disk>(pool: &mut Pool<D>, now_ns: u64) -> Result<(), String> {
    make_usr_dirs_retrying(pool, now_ns, 0)
}

/// [`make_usr_dirs`], each directory made [`retried`] up to `retries` times.
fn make_usr_dirs_retrying<D: Disk>(
    pool: &mut Pool<D>,
    now_ns: u64,
    retries: u32,
) -> Result<(), String> {
    let usr = pool
        .volume("usr")
        .map_err(|e| format!("volume usr: {e:?}"))?
        .ok_or("no volume usr")?;
    let owner = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    for path in USR_DIRS {
        let mut at = ROOT_OBJ;
        for name in path.split('/') {
            at = match pool.lookup(usr, at, name.as_bytes()) {
                Ok(Some(obj)) => obj,
                Ok(None) => retried(pool, now_ns, retries, |pool, _| {
                    pool.create(usr, at, name.as_bytes(), ObjKind::Dir, owner, now_ns)
                })
                .map_err(|e| format!("usr/{path}: {e:?}"))?,
                Err(e) => return Err(format!("usr/{path}: {e:?}")),
            };
        }
    }
    Ok(())
}

/// The files for `/etc` of a run disk, besides `console.conf`: the models that programs may ask.
/// The one entry is the model server on the Mac that runs the guest (assistant design §4.1). A
/// disk for tests or development has none, so nothing in a boot check reaches for the network.
fn run_etc_files() -> Vec<(String, Vec<u8>)> {
    const MODELS: &str = "\
# The language models that programs may ask, through llmd (/svc/llm). Only an administrator
# changes this file. llmd reads it again when it changes.
default = \"mac\"

[model.mac]
kind = \"chat-completions\"
# The Mac that runs this machine: 10.0.2.2 is its address in QEMU's own network.
address = \"http://10.0.2.2:8081/v1\"
# llmd asks the server which model it has. If it has several, name one here: model = \"...\"
place = \"My Mac\"
# This address never leaves the Mac. That of another computer must be https.
plain_http = true
# The model may ask Sumi for the open windows, and for what is in them, during an answer.
tools = true
# What the model is, for people.
called = \"Qwen3.8 27B\"
# How hard it thinks: none, low or medium. Without this line the server decides.
effort = \"medium\"
";
    vec![("models.toml".into(), MODELS.into())]
}

/// Refuses [`Seed::etc_files`] that name a file that is empty, `.` or `..`, holds a `/` or a
/// NUL, or is one of [`SEED_ETC_NAMES`].
fn check_etc_files(files: &[(String, Vec<u8>)]) -> Result<(), String> {
    for (name, _) in files {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains(['/', '\0'])
            || SEED_ETC_NAMES.contains(&name.as_str())
        {
            return Err(format!("the seed's /etc file {name:?} is refused"));
        }
    }
    Ok(())
}

/// Writes `files` ([`Seed::etc_files`]) at the root of a new pool's `etc` volume, each
/// `0/0/0o644`, uncommitted, after [`check_etc_files`].
fn write_etc_files<D: Disk>(
    pool: &mut Pool<D>,
    files: &[(String, Vec<u8>)],
    now_ns: u64,
) -> Result<(), String> {
    check_etc_files(files)?;
    if files.is_empty() {
        return Ok(());
    }
    let etc = etc_volume(pool)?;
    let new = files.iter().map(|(name, data)| NewFile {
        vol: etc,
        at: "etc",
        name,
        data,
        owner: PUBLIC_FILE,
    });
    write_files(pool, new, now_ns)
}

/// Write the new desktop's bundles, relative to `/applications`, in the
/// initial commit. Give each file its declared mode and every directory
/// mode 0755, all owned by 0/0. A console or scripted image passes none.
fn write_applications<D: Disk>(
    pool: &mut Pool<D>,
    applications: &[crate::image::SysFile],
    now_ns: u64,
) -> Result<(), String> {
    let apps = pool
        .volume("applications")
        .map_err(|e| format!("volume applications: {e:?}"))?
        .ok_or("volume applications: missing")?;
    for file in applications {
        let mut parent = ROOT_OBJ;
        let mut parts = file.path.split('/');
        let name = parts.next_back().ok_or("missing app filename")?;
        let error = |e| format!("applications/{}: {e:?}", file.path);
        for dir in parts {
            parent = match pool.lookup(apps, parent, dir.as_bytes()).map_err(error)? {
                Some(obj) => obj,
                None => pool
                    .create(apps, parent, dir.as_bytes(), ObjKind::Dir, SYS_DIR, now_ns)
                    .map_err(error)?,
            };
        }
        let owner = Owner {
            mode: u32::from(file.mode),
            ..PUBLIC_FILE
        };
        let obj = pool
            .create(apps, parent, name.as_bytes(), ObjKind::File, owner, now_ns)
            .map_err(error)?;
        pool.write(apps, obj, 0, &file.data, now_ns)
            .map_err(error)?;
    }
    Ok(())
}

/// Writes the accounts `a` as `accountd`'s record in a new `service/accountd` volume, with
/// their public copies in `/etc` ([`make_image_as`], [`first_boot_disk`]'s cut), uncommitted.
fn write_record<D: Disk>(
    pool: &mut Pool<D>,
    a: &crate::accounts::Files,
    now_ns: u64,
) -> Result<(), String> {
    let storage = pool
        .create_volume(
            ACCOUNTD_STORAGE,
            random16(),
            VolumeKind::Service,
            STORAGE_ROOT,
            now_ns,
        )
        .map_err(|e| format!("volume {ACCOUNTD_STORAGE}: {e:?}"))?;
    let etc = etc_volume(pool)?;
    let file = |vol, at, owner| {
        move |name, data| NewFile {
            vol,
            at,
            name,
            data,
            owner,
        }
    };
    let private = file(storage, ACCOUNTD_STORAGE, PRIVATE_FILE);
    let public = file(etc, "etc", PUBLIC_FILE);
    let files: [NewFile; 6] = [
        private("passwd", a.passwd.as_bytes()),
        private("group", a.group.as_bytes()),
        private("hashes", a.hashes.as_bytes()),
        private("retired", b""),
        public("passwd", a.passwd.as_bytes()),
        public("group", a.group.as_bytes()),
    ];
    write_files(pool, files, now_ns)
}

/// The four files of `accountd`'s record in its storage ([`write_record`]).
const RECORD_FILES: [&str; 4] = ["passwd", "group", "hashes", "retired"];

/// Removes `accountd`'s record from the pool of the disposable boot disk at `path` (KuraFS
/// 6M-2, the `normal-noaccounts` boot): the four files of `service/accountd` that are there go,
/// in one commit; the volume, `/etc` and everything else stay. Only for a disk under one of
/// the test boots' folders of `root` (`crate::boot_parent` of each guest: `target/sumi/boots/`,
/// `target/arm-boots/`, compared by whole path components, so `target/sumi/boots-x` is no
/// test boot's), with no `..`: any other path, the run disk included, is refused before it is
/// opened.
pub(crate) fn remove_account_record(root: &Path, path: &Path) -> Result<(), String> {
    test_boot_disk(root, path, "an account record is removed")?;
    let mut pool = open_pool(path, Mode::ReadWrite)?;
    let fail = |what: &str, e: &dyn std::fmt::Debug| format!("{}: {what}: {e:?}", path.display());
    let storage = pool
        .volume(ACCOUNTD_STORAGE)
        .map_err(|e| fail(ACCOUNTD_STORAGE, &e))?
        .ok_or_else(|| fail(ACCOUNTD_STORAGE, &"missing"))?;
    let now = now_ns();
    for name in RECORD_FILES {
        let there = pool
            .lookup(storage, ROOT_OBJ, name.as_bytes())
            .map_err(|e| fail(name, &e))?;
        if there.is_some() {
            pool.unlink(storage, ROOT_OBJ, name.as_bytes(), now)
                .map_err(|e| fail(name, &e))?;
        }
    }
    pool.commit(now).map_err(|e| fail("commit", &e))?;
    Ok(())
}

/// Break just the installed second stage on a disposable disk (7B, S01).
/// Start with the checked build, then change one byte through Kura so its
/// checksums stay valid. The build, its boot module and its installation
/// pin stay intact (K-R1). Return the expected files for a read-only check
/// after the boot, including the deliberately invalid UTF-8.
pub(crate) fn bad_system_disk(
    root: &Path,
    path: &Path,
    sys: &[crate::image::SysFile],
) -> Result<Vec<crate::image::SysFile>, String> {
    test_boot_disk(root, path, "the installed configuration is damaged")?;
    check_sys_files(path, sys)?;
    let mut files = sys.to_vec();
    let config = files
        .iter_mut()
        .find(|f| f.path == "etc/services.conf")
        .ok_or("missing /sys/etc/services.conf")?;
    std::str::from_utf8(&config.data).map_err(|e| format!("invalid build configuration: {e}"))?;
    *config
        .data
        .first_mut()
        .ok_or("empty /sys/etc/services.conf")? = 0xff;
    let update = sync_sys(path, &files, now_ns())?;
    if update.written != 1 || update.removed != 0 {
        return Err(format!(
            "expected only the second stage to change: {update:?}"
        ));
    }
    Ok(files)
}

/// Refuses `path` unless it is a disk under one of the test boots' folders of `root` (as
/// [`remove_account_record`] says), with no `..`: `what` is done only to a test boot's disk.
fn test_boot_disk(root: &Path, path: &Path, what: &str) -> Result<(), String> {
    let inside = [crate::guest::Guest::X86, crate::guest::Guest::Arm]
        .into_iter()
        .any(|guest| path.starts_with(root.join(crate::boot_parent(guest))));
    if !inside
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(format!(
            "{}: {what} only on a test boot's disk",
            path.display()
        ));
    }
    Ok(())
}

/// Makes the disposable boot disk at `path` a first-boot disk (KuraFS 6M-3b-2, the
/// `normal-firstboot` boots): a new fresh installation ([`Provision::FirstBoot`], with
/// `console_conf`), [`KURA_DISK_BYTES`] long, replacing what was there. With `cut`, those
/// accounts are then written as `accountd`'s record and committed, and provisioning is left
/// unmarked: the disk a cut between the first administrator's save and its mark leaves
/// (`normal-firstboot-cut`). Only for a disk under a test boot's folder of `root`
/// ([`test_boot_disk`]): any other path, the run disk included, is refused before it is
/// touched.
pub(crate) fn first_boot_disk(
    root: &Path,
    path: &Path,
    console_conf: &[u8],
    cut: Option<&crate::accounts::Files>,
) -> Result<(), String> {
    test_boot_disk(root, path, "a first-boot disk is made")?;
    let now = now_ns();
    make_image_as(
        path,
        KURA_DISK_BYTES,
        true,
        now,
        Provision::FirstBoot {
            console_conf,
            applications: &[],
            etc_files: &[],
        },
    )?;
    if let Some(accounts) = cut {
        let mut pool = open_pool(path, Mode::ReadWrite)?;
        write_record(&mut pool, accounts, now).map_err(|e| format!("{}: {e}", path.display()))?;
        pool.commit(now)
            .map_err(|e| format!("{}: commit: {e:?}", path.display()))?;
    }
    Ok(())
}

/// The run disk's path under the current checkout `root`.
pub fn run_disk_path(root: &Path) -> PathBuf {
    root.join(RUN_DISK)
}

/// One decision governs both the boot module and host disk admission. A
/// startup key is sampled too late to cancel an ordinary host refresh.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RunMode {
    Ordinary,
    Recovery,
    /// Explicit recovery with the boot module's own payload on read-only blk1.
    InstallMedia,
}

impl RunMode {
    /// Refuse a misplaced media switch before a normal launch could refresh
    /// the very installation that the operator wants recovery to inspect.
    pub(crate) fn from_flags(recovery: bool, media: bool) -> Result<Self, &'static str> {
        match (recovery, media) {
            (false, false) => Ok(Self::Ordinary),
            (true, false) => Ok(Self::Recovery),
            (true, true) => Ok(Self::InstallMedia),
            (false, true) => Err("--install-media requires run --recovery"),
        }
    }

    /// Keep the lock until QEMU exits, even for an absent disk. Recovery
    /// only inspects the path. Do not even open the pool to check whether
    /// refresh would be safe, since writable open can resume maintenance.
    pub(crate) fn attach<'a>(
        self,
        guest: crate::guest::Guest,
        disk: &'a Path,
        sys: Option<&[crate::image::SysFile]>,
    ) -> Result<(File, Option<&'a Path>), String> {
        let (lock, selected) = lock_run_disk(disk)?;
        if self == Self::Ordinary {
            refresh_run_disk(guest, disk, selected, sys);
        } else if self == Self::InstallMedia && selected.is_some() {
            // A partial last sector is invisible to the guest's
            // whole-device blank check. Refuse it before assigning an ID.
            let info = image_target_info(disk)?.ok_or("installation target disappeared")?;
            if !info.len().is_multiple_of(SECTOR as u64) {
                return Err(format!(
                    "{} must contain only whole sectors",
                    disk.display()
                ));
            }
        }
        Ok((lock, selected))
    }
}

/// Take the run image lock and select an existing file without opening it.
pub fn lock_run_disk(disk: &Path) -> Result<(File, Option<&Path>), String> {
    let lock = lock_disk(disk)?;
    let inspect = |e| format!("cannot inspect {}: {e}", disk.display());
    let info = match fs::symlink_metadata(disk) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((lock, None)),
        Err(e) => return Err(inspect(e)),
        // A dangling link is a host configuration error.
        Ok(m) if m.is_symlink() => fs::metadata(disk).map_err(inspect)?,
        Ok(m) => m,
    };
    if !info.is_file() || disk.to_str().is_none_or(|s| s.contains([',', ':'])) {
        return Err(format!("invalid QEMU image path {}", disk.display()));
    }
    Ok((lock, Some(disk)))
}

pub fn lock_disk(disk: &Path) -> Result<File, String> {
    let path = PathBuf::from(format!("{}.lock", disk.display()));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!(
                "xtask: waiting for another run of the run disk ({})",
                path.display()
            );
            file.lock()
                .map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
        }
        Err(TryLockError::Error(e)) => return Err(format!("cannot lock {}: {e}", path.display())),
    }
    Ok(file)
}

// Only the boot owner, under lock, can complete an interrupted purge.
// Opening a pool, inspecting a disk and refreshing sys stay read-only on a fence.
fn finish_maintenance(path: &Path) -> bool {
    let Ok(mut disk) = FileDisk::open(path, true) else {
        return false;
    };
    let Ok(Some((start, len))) = gpt::find(&mut disk, &KURA_POOL_TYPE) else {
        return false;
    };
    let Ok(mut part) = Partition::new(disk, start, len) else {
        return false;
    };
    matches!(sumi_kurafs::purge::resume(&mut part), Ok(true))
}

/// Only the complete pre-Kura test pattern can be archived automatically.
/// The old writer numbered the sectors. The uniform SUMI fixture is also
/// recognized. A missing GPT by itself might be damage to an existing pool.
fn legacy_disk(path: &Path) -> Result<bool, String> {
    let file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if file.metadata().map_err(|e| e.to_string())?.len() != 4 << 20 {
        return Ok(false);
    }
    let mut numbered = true;
    let mut uniform = true;
    let mut expected = [0; SECTOR];
    expected[..4].copy_from_slice(b"SUMI");
    let mut reader = std::io::BufReader::new(file);
    for n in 0..(4 << 20) / SECTOR {
        let mut sector = [0; SECTOR];
        reader.read_exact(&mut sector).map_err(|e| e.to_string())?;
        expected[4..8].copy_from_slice(&(n as u32).to_le_bytes());
        numbered &= sector == expected;
        uniform &= sector.chunks_exact(4).all(|word| word == b"SUMI");
        if !uniform && !numbered {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Exercise legacy build image handling against synthetic run paths.
#[cfg(test)]
pub fn keep_run_disk(
    root: &Path,
    now_ns: u64,
    seed: &Seed,
) -> Result<(PathBuf, Option<String>), String> {
    keep_disk(run_disk_path(root), now_ns, seed)
}

/// Prepare a scratch build image only. Never call on a boot source.
pub fn keep_disk(
    path: PathBuf,
    now_ns: u64,
    seed: &Seed,
) -> Result<(PathBuf, Option<String>), String> {
    let mut message = None;
    if image_target_info(&path)?.is_some() {
        match open_pool(&path, Mode::ReadOnly) {
            Ok(_) => {}
            Err(PoolError::Other(_)) if finish_maintenance(&path) => {
                open_pool(&path, Mode::ReadOnly).map_err(|e| e.to_string())?;
                message = Some(format!(
                    "xtask: completed interrupted Kura purge on {RUN_DISK}"
                ));
            }
            Err(PoolError::Unsupported(why) | PoolError::Other(why)) => {
                return Err(format!(
                    "{RUN_DISK} did not open ({why}); left as it is: check it with `cargo \
                     xtask kura-check {}`, or move it away to have a new one made",
                    path.display()
                ));
            }
            Err(PoolError::NotKura(why)) => {
                let old = PathBuf::from(format!("{}.old", path.display()));
                if fs::symlink_metadata(&old).is_ok() {
                    return Err(format!(
                        "{RUN_DISK} is no Kura disk of this version ({why}), and \
                         {RUN_DISK}.old is still there: move {} away to have {RUN_DISK} \
                         kept as it and a new one made",
                        old.display()
                    ));
                }
                if !legacy_disk(&path)? {
                    return Err(format!(
                        "{} did not open ({why}), left as it is. Move it away explicitly to create a new disk.",
                        path.display()
                    ));
                }
                fs::rename(&path, &old).map_err(|e| {
                    format!("cannot rename {} to {}: {e}", path.display(), old.display())
                })?;
                message = Some(format!(
                    "xtask: {RUN_DISK} is no Kura disk of this version ({why}); kept as \
                     {RUN_DISK}.old, made a new one"
                ));
            }
        }
    }
    make_image(&path, RUN_DISK_BYTES, false, now_ns, seed)?;
    Ok((path, message))
}

/// Opens the disk read-only and runs the pool's check.
pub fn check_image(path: &Path) -> Result<CheckReport, String> {
    let mut part = pool_partition(path, Mode::ReadOnly)?;
    let result = sumi_kurafs::health::diagnose(&mut part);
    if result.denied_mutations() != 0 {
        return Err(format!(
            "{}: attempted mutation during diagnosis",
            path.display()
        ));
    }
    if let Some(error) = result.failure() {
        return Err(format!(
            "{}: check: {error:?} (reader revision {:#010x})",
            path.display(),
            sumi_kurafs::format::FORMAT_VERSION
        ));
    }
    if result.status().coverage != sumi_kurafs::health::Coverage::Legacy
        && !result.complete()
        && result.report().is_some_and(CheckReport::is_clean)
    {
        return Err(format!(
            "{}: incomplete diagnosis ({:?})",
            path.display(),
            result.state()
        ));
    }
    result
        .into_report()
        .ok_or_else(|| format!("{}: no usable diagnostic report", path.display()))
}

/// The Mac's clock, in nanoseconds since the Unix epoch.
pub fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_nanos()).ok())
        .unwrap_or(0)
}

/// `kura-image`'s options.
#[derive(Debug, Default, PartialEq, Eq)]
struct ImageArgs {
    fresh: bool,
    first_boot: bool,
    seed_accounts: bool,
    run: bool,
    console: bool,
}

fn parse_image_args(args: impl Iterator<Item = String>, usage: &str) -> Result<ImageArgs, String> {
    let mut parsed = ImageArgs::default();
    for arg in args {
        match arg.as_str() {
            "--fresh" => parsed.fresh = true,
            "--first-boot" => parsed.first_boot = true,
            "--run" => parsed.run = true,
            "--seed-accounts" => parsed.seed_accounts = true,
            "--console" => parsed.console = true,
            _ => return Err(format!("unknown argument `{arg}`\n{usage}")),
        }
    }
    if (parsed.seed_accounts || parsed.console) && !parsed.run {
        return Err(format!(
            "--seed-accounts and --console require --run\n{usage}"
        ));
    }
    if parsed.first_boot && parsed.seed_accounts {
        return Err(format!("choose --first-boot or --seed-accounts\n{usage}"));
    }
    Ok(parsed)
}

/// Build a staging image, never the active run disk. The 128 MiB development
/// image retains its traditional seed. A new `--run` image waits for console
/// setup unless `--seed-accounts` explicitly requests local development users.
/// Both desktop choices install Edit once. `--console` omits it. Every `--run`
/// image names the Mac's model server in `/etc/models.toml`; no other does.
pub fn image_command(
    root: &Path,
    guest: crate::guest::Guest,
    args: impl Iterator<Item = String>,
    usage: &str,
) -> Result<bool, String> {
    let options = parse_image_args(args, usage)?;
    create_image(root, guest, options, || {
        crate::sdk::editor_files(root, guest, false)
    })
}

/// Defer both credential access and guest-toolchain work until we know
/// there is a new image to make. Build in a private sibling file so a
/// failed build or interruption leaves the previous staging image intact.
fn create_image(
    root: &Path,
    guest: crate::guest::Guest,
    options: ImageArgs,
    editor: impl FnOnce() -> Result<Vec<crate::image::SysFile>, String>,
) -> Result<bool, String> {
    let ImageArgs {
        fresh,
        first_boot,
        seed_accounts,
        run,
        console,
    } = options;
    let (image, bytes) = image_target(guest, run);
    let path = root.join(image);
    let _lock = lock_disk(&path)?;
    let exists = image_target_info(&path)?.is_some();
    let setup = first_boot || (run && !seed_accounts);
    let made = if exists
        && !fresh
        && keep_image(&path, first_boot).map_err(|e| own_replace_hint(&e, guest, run))?
    {
        Made::Kept
    } else {
        let temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("missing output folder")?)
            .map_err(|e| format!("{image}: {e}"))?;
        // Do not invoke the guest toolchain for a bad explicit account
        // seed. Default `--run` must never even open the local file.
        let applications = || {
            if run && !console {
                editor()
            } else {
                Ok(Vec::new())
            }
        };
        let etc_files = if run { run_etc_files() } else { Vec::new() };
        if setup {
            let conf = crate::image::normal_console_conf(root)?;
            let desktop = applications()?;
            let provision = Provision::FirstBoot {
                console_conf: &conf,
                applications: &desktop,
                etc_files: &etc_files,
            };
            make_image_as(temp.path(), bytes, true, now_ns(), provision)?;
        } else {
            let seed = if seed_accounts {
                Seed {
                    accounts: crate::accounts::files_for(
                        root,
                        crate::accounts::Source::RequiredOwner,
                    )?,
                    console_conf: crate::image::normal_console_conf(root)?,
                    applications: applications()?,
                    etc_files,
                }
            } else {
                crate::image::normal_seed(root)?
            };
            make_image(temp.path(), bytes, true, now_ns(), &seed)?;
        }
        if exists {
            // Either --fresh was explicit, or keep_image read an entirely
            // zero file. Recheck the latter after the potentially slow build.
            if !fresh && !all_zero(&path)? {
                return Err(format!("{image} changed during image creation"));
            }
            temp.persist(&path)
        } else {
            temp.persist_noclobber(&path)
        }
        .map_err(|e| format!("cannot publish {image}: {e}"))?;
        Made::Made
    };
    match made {
        Made::Made if setup => println!(
            "kura: made {image} ({} MiB). Create the first administrator on the Sumi console.",
            bytes >> 20
        ),
        Made::Made => println!("kura: made {image} ({} MiB)", bytes >> 20),
        Made::Kept => {
            if run {
                // A previous --run output can outlive a change of the default size.
                // Do not silently hand it back as the new image, or replace it.
                let len = fs::metadata(&path)
                    .map_err(|e| format!("{image}: {e}"))?
                    .len();
                if len < bytes {
                    return Err(format!(
                        "kept {image} ({} MiB), smaller than the {} MiB run disk. Back it up \
                         before using `cargo xtask --arch {} kura-image --run --fresh` to replace only \
                         this staging image",
                        len >> 20,
                        bytes >> 20,
                        guest.name()
                    ));
                }
            }
            println!("kura: kept {image}");
        }
    }
    Ok(true)
}

/// `cargo xtask kura-check [PATH]`; false when the disk is not clean.
pub fn check_command(
    root: &Path,
    guest: crate::guest::Guest,
    mut args: impl Iterator<Item = String>,
    usage: &str,
) -> Result<bool, String> {
    let path = match args.next() {
        Some(p) => PathBuf::from(p),
        None => root.join(guest_image(guest)),
    };
    if let Some(extra) = args.next() {
        return Err(format!("unexpected argument `{extra}`\n{usage}"));
    }
    let r = check_image(&path)?;
    println!("kura: {} blocks verified", r.blocks_verified);
    if !r.replica_faults.is_empty() || r.faults_truncated {
        println!(
            "kura: {} failed replicas{}",
            r.replica_faults.len(),
            if r.faults_truncated {
                " (report truncated)"
            } else {
                ""
            }
        );
    }
    if !r.repaired.is_empty() {
        println!("kura: {} repairable blocks (read-only)", r.repaired.len());
    }
    println!("kura: {} damaged items", r.damaged.len());
    println!(
        "kura: free {} recorded, {} recomputed",
        r.free_recorded, r.free_recomputed
    );
    println!("kura: {} leaked, {} used twice", r.leaked, r.doubly_used);
    if r.is_clean() {
        println!("kura: clean");
        Ok(true)
    } else {
        println!("kura: NOT clean");
        Ok(false)
    }
}

#[cfg(test)]
mod attach_tests;

#[cfg(test)]
mod refresh_tests;

#[cfg(test)]
mod recipe_tests;

#[cfg(test)]
mod purge_tests;

#[cfg(test)]
mod system_tests;

/// A seed for tests of other modules.
#[cfg(test)]
pub(crate) fn root_seed() -> Seed {
    tests::seed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_kurafs::{Disk, DiskError, Mode, VolumeKind};

    pub(super) fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("xtask-kura-{name}-{}", std::process::id()))
    }

    fn volumes(p: &Path) -> Vec<(String, VolumeKind)> {
        let mut pool = open_pool(p, Mode::ReadOnly).unwrap();
        pool.volumes()
            .unwrap()
            .into_iter()
            .map(|v| (v.name, v.kind))
            .collect()
    }

    #[test]
    fn make_image_writes_a_clean_pool_with_the_system_volumes() {
        let p = temp("make");
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()),
            Ok(Made::Made)
        );
        assert_eq!(std::fs::metadata(&p).unwrap().len(), KURA_DISK_BYTES);
        assert!(check_image(&p).unwrap().is_clean());
        let want: Vec<(String, VolumeKind)> = [
            ("sys", VolumeKind::Sealed),
            ("usr", VolumeKind::File),
            ("applications", VolumeKind::File),
            ("etc", VolumeKind::File),
            ("var", VolumeKind::File),
            // The seed's (decision C6).
            ("service/accountd", VolumeKind::Service),
        ]
        .into_iter()
        .map(|(n, k)| (n.to_string(), k))
        .collect();
        assert_eq!(volumes(&p), want);
        // 6L-1: a made disk carries the installation record and its bit.
        let record = open_pool(&p, Mode::ReadOnly)
            .unwrap()
            .install_record()
            .unwrap();
        assert_ne!(record.install, [0; 16]);
        assert_eq!(record.trial, sumi_kurafs::TrialState::None);
        // 6L-2: the first change after the format names `sys` the default system; 6M-3: the
        // second marks provisioning complete at the commit that holds the accounts, and the
        // pool was never fresh.
        assert_eq!(record.generation, 3);
        assert!(!record.fresh);
        let boundary = record.provisioned.unwrap();
        let at = sumi_kurafs::Pool::open_at(
            pool_partition(&p, Mode::ReadOnly).unwrap(),
            boundary,
            Mode::ReadOnly,
        );
        let mut at = at.unwrap();
        let storage = at.volume(ACCOUNTD_STORAGE).unwrap().unwrap();
        for name in RECORD_FILES {
            let found = at.lookup(storage, ROOT_OBJ, name.as_bytes()).unwrap();
            assert!(found.is_some());
        }
        assert_eq!(at.last_commit(), boundary);
        drop(at);
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let sys = pool.volume("sys").unwrap().unwrap();
        let uuid = pool
            .volumes()
            .unwrap()
            .into_iter()
            .find(|v| v.id == sys)
            .unwrap()
            .uuid;
        assert_eq!(record.default_system, Some(uuid));
        assert_eq!(
            pool.system_to_serve(None),
            Ok(sumi_kurafs::ServedSystem {
                role: sumi_kurafs::SystemRole::Default,
                uuid,
                vol: sys,
            })
        );
        drop(pool);
        std::fs::remove_file(&p).unwrap();
    }

    /// Makes the pool at `p` look made before the installation record (6L-1): bit 1 cleared
    /// on every commit slot of both rings.
    pub(super) fn strip_install_bit(p: &Path) {
        use sumi_kurafs::format::{Slot, install::INSTALL_INCOMPAT};
        let mut part = pool_partition(p, Mode::ReadWrite).unwrap();
        let page = sumi_kurafs::BLOCK as u64;
        let n = part.size() / page;
        for at in (1..=74).chain(n - 75..=n - 2) {
            let mut b = [0; sumi_kurafs::BLOCK];
            part.read(at * page, &mut b).unwrap();
            if let Ok(mut slot) = Slot::decode(&b) {
                slot.incompat &= !INSTALL_INCOMPAT;
                part.write(at * page, &slot.encode().unwrap()).unwrap();
            }
        }
        part.flush().unwrap();
    }

    /// Owner ruling Q10: a disk from before the installation record is
    /// refused with the way to recreate it, and nothing touches it.
    #[test]
    fn a_disk_from_before_the_installation_record_is_refused_and_kept() {
        let p = temp("predates");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        strip_install_bit(&p);
        let before = std::fs::read(&p).unwrap();
        let e = make_image(&p, KURA_DISK_BYTES, false, 2_000_000_000, &seed()).unwrap_err();
        assert!(e.contains("predates the installation record"), "{e}");
        // The way out moves the disk away first: `kura-image` writes only under target/sumi.
        assert!(e.contains("move it to a safe place first"), "{e}");
        assert!(e.contains("`cargo xtask kura-image --run`"), "{e}");
        assert!(!e.contains("--fresh"), "{e}");
        let e = keep_disk(p.clone(), 2_000_000_000, &seed()).unwrap_err();
        assert!(e.contains("predates the installation record"), "{e}");
        assert!(e.contains("left as it is"), "{e}");
        assert!(matches!(
            open_pool(&p, Mode::ReadWrite),
            Err(PoolError::Unsupported(_))
        ));
        assert_eq!(std::fs::read(&p).unwrap(), before);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn make_image_keeps_an_existing_pool() {
        let p = temp("keep");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        let last = open_pool(&p, Mode::ReadOnly).unwrap().last_commit();
        let before = std::fs::read(&p).unwrap();
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, false, 2_000_000_000, &seed()),
            Ok(Made::Kept)
        );
        assert_eq!(open_pool(&p, Mode::ReadOnly).unwrap().last_commit(), last);
        assert!(std::fs::read(&p).unwrap() == before);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn make_image_fresh_replaces_it() {
        let p = temp("fresh");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        {
            let mut pool = open_pool(&p, Mode::ReadWrite).unwrap();
            let root = sumi_kurafs::Owner {
                uid: 0,
                gid: 0,
                mode: 0o755,
            };
            pool.create_volume("extra", [7; 16], VolumeKind::File, root, 1_500_000_000)
                .unwrap();
            pool.commit(1_600_000_000).unwrap();
        }
        assert!(volumes(&p).iter().any(|(n, _)| n == "extra"));
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, true, 2_000_000_000, &seed()),
            Ok(Made::Made)
        );
        assert!(!volumes(&p).iter().any(|(n, _)| n == "extra"));
        std::fs::remove_file(&p).unwrap();
    }

    /// KuraFS 6M-3: a first-boot disk is a fresh installation: the record's fresh flag, no
    /// boundary, `sys` the default, no account file and no `service/accountd`, and only
    /// `etc/console.conf` in `etc`.
    #[test]
    fn a_first_boot_disk_is_fresh_and_holds_no_account() {
        let p = temp("first-boot");
        let made = make_image_as(
            &p,
            KURA_DISK_BYTES,
            false,
            1_000_000_000,
            Provision::FirstBoot {
                applications: &[],
                etc_files: &[],
                console_conf: b"timezone = UTC\n",
            },
        );
        assert_eq!(made, Ok(Made::Made));
        assert!(check_image(&p).unwrap().is_clean());
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let record = pool.install_record().unwrap();
        assert!(record.fresh);
        assert_eq!(record.provisioned, None);
        assert_eq!(record.generation, 2);
        assert!(record.default_system.is_some());
        assert!(pool.awaiting_first_administrator());
        assert!(pool.volume(ACCOUNTD_STORAGE).unwrap().is_none());
        let etc = pool.volume("etc").unwrap().unwrap();
        let names: Vec<Vec<u8>> = pool
            .read_dir(etc, ROOT_OBJ, 0, 64)
            .unwrap()
            .entries
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, [b"console.conf".to_vec()]);
        drop(pool);
        // No file anywhere on the pool holds an account file's name or a hash.
        let image = std::fs::read(&p).unwrap();
        assert!(!image.windows(9).any(|w| w == b"$argon2id"));
        std::fs::remove_file(&p).unwrap();
    }

    /// KuraFS 6M-3: an existing Kura disk is never kept as a first-boot disk; without `fresh`
    /// it is refused and left as it is, and `fresh` replaces it.
    #[test]
    fn a_first_boot_disk_replaces_a_kura_disk_only_when_fresh() {
        let p = temp("first-boot-kept");
        let first_boot = Provision::FirstBoot {
            applications: &[],
            etc_files: &[],
            console_conf: b"timezone = UTC\n",
        };
        let now = 1_000_000_000;
        assert_eq!(
            make_image(&p, KURA_DISK_BYTES, false, now, &seed()),
            Ok(Made::Made)
        );
        let before = std::fs::read(&p).unwrap();
        let e = make_image_as(&p, KURA_DISK_BYTES, false, now, first_boot).unwrap_err();
        assert!(e.contains("--first-boot --fresh"), "{e}");
        assert!(e.contains(p.to_str().unwrap()), "{e}");
        assert!(std::fs::read(&p).unwrap() == before);
        assert_eq!(
            make_image_as(&p, KURA_DISK_BYTES, true, now, first_boot),
            Ok(Made::Made)
        );
        let pool = open_pool(&p, Mode::ReadOnly).unwrap();
        assert!(pool.install_record().unwrap().fresh);
        drop(pool);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn make_image_refuses_a_foreign_file() {
        let p = temp("foreign");
        let files: [Vec<u8>; 2] = [b"SUMI".repeat(1 << 20), vec![0x5A; 1000]];
        for bytes in files {
            std::fs::write(&p, &bytes).unwrap();
            let e = make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap_err();
            assert!(e.contains("--fresh"), "{e}");
            assert!(e.contains(p.to_str().unwrap()), "{e}");
            assert!(std::fs::read(&p).unwrap() == bytes);
        }
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn file_disk_checks_ranges() {
        let p = temp("range");
        std::fs::write(&p, vec![0u8; 65536]).unwrap();
        let mut d = FileDisk::open(&p, true).unwrap();
        assert_eq!(d.size(), 65536);
        assert_eq!(d.read(1, &mut [0u8; 512]), Err(DiskError::Unaligned));
        assert_eq!(
            d.read(65536 - 512, &mut [0u8; 1024]),
            Err(DiskError::OutOfRange)
        );
        let data: Vec<u8> = (0..4096u32).map(|i| (i * 7) as u8).collect();
        d.write(4096, &data).unwrap();
        d.flush().unwrap();
        let mut back = vec![0u8; 4096];
        d.read(4096, &mut back).unwrap();
        assert!(back == data);
        drop(d);
        let mut ro = FileDisk::open(&p, false).unwrap();
        assert_eq!(ro.write(0, &[0u8; 512]), Err(DiskError::Io));
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn new_pools_have_var_dirs() {
        use sumi_kurafs::{ObjKind, ROOT_OBJ};
        let p = temp("vardirs");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let var = pool.volume("var").unwrap().unwrap();
        for name in ["log", "state", "private"] {
            let obj = pool.lookup(var, ROOT_OBJ, name.as_bytes()).unwrap();
            let st = pool
                .stat(var, obj.unwrap_or_else(|| panic!("no {name}")))
                .unwrap();
            assert_eq!(st.kind, ObjKind::Dir, "{name}");
            assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o755), "{name}");
        }
        assert!(check_image(&p).unwrap().is_clean());
        std::fs::remove_file(&p).unwrap();
    }

    /// Phase 10 stage 4, Task 5: a new pool's `usr` volume holds [`USR_DIRS`], each a
    /// directory `0/0/0o755`, in this order of depth (`local` before `local/bin`).
    #[test]
    fn new_pool_has_usr_dirs() {
        use sumi_kurafs::{ObjKind, ROOT_OBJ};
        assert_eq!(
            USR_DIRS,
            &["local", "local/bin", "local/lib", "bin", "lib"][..]
        );
        let p = temp("usrdirs");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed()).unwrap();
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let usr = pool.volume("usr").unwrap().unwrap();
        for path in USR_DIRS {
            let mut obj = ROOT_OBJ;
            for name in path.split('/') {
                obj = pool
                    .lookup(usr, obj, name.as_bytes())
                    .unwrap()
                    .unwrap_or_else(|| panic!("no usr/{path}"));
            }
            let st = pool.stat(usr, obj).unwrap();
            assert_eq!(st.kind, ObjKind::Dir, "{path}");
            assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o755), "{path}");
        }
        assert!(check_image(&p).unwrap().is_clean());
        std::fs::remove_file(&p).unwrap();
    }

    /// A seed of root alone (nothing to hash) and a `console.conf`.
    pub(super) fn seed() -> Seed {
        Seed {
            accounts: crate::accounts::files(&[], || [5; 16]).unwrap(),
            applications: Vec::new(),
            console_conf: b"timezone = UTC0\n".to_vec(),
            etc_files: Vec::new(),
        }
    }

    /// A seed of the test users (`user/testconf/accounts`) and a `console.conf`.
    pub(super) fn test_seed() -> Seed {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let accounts = crate::accounts::read(&root.join(crate::accounts::TEST)).unwrap();
        Seed {
            accounts: crate::accounts::files(&accounts, || [5; 16]).unwrap(),
            applications: Vec::new(),
            console_conf: b"# the image's\ntimezone = UTC0\n".to_vec(),
            etc_files: Vec::new(),
        }
    }

    /// The contents, uid, gid and mode of the file `name` in the root of volume `vol`.
    fn file(pool: &mut KuraPool, vol: &str, name: &str) -> (Vec<u8>, u32, u32, u32) {
        use sumi_kurafs::ROOT_OBJ;
        let vol = pool
            .volume(vol)
            .unwrap()
            .unwrap_or_else(|| panic!("no {vol}"));
        let obj = pool.lookup(vol, ROOT_OBJ, name.as_bytes()).unwrap();
        let obj = obj.unwrap_or_else(|| panic!("no {name}"));
        let st = pool.stat(vol, obj).unwrap();
        let mut buf = vec![0u8; st.size as usize + 1];
        let n = pool.read(vol, obj, 0, &mut buf).unwrap();
        buf.truncate(n);
        (buf, st.uid, st.gid, st.mode)
    }

    /// Phase 10 stage 3, decision C6: a new disk holds `accountd`'s record in its storage, the
    /// four files `0/0/0o600` (`retired` empty), and the public copies and `console.conf` in
    /// `/etc`, `0o644`.
    #[test]
    fn seeded_pool_holds_the_record() {
        let p = temp("seeded");
        let seed = test_seed();
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed).unwrap();
        assert!(check_image(&p).unwrap().is_clean());
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let storage = pool.volume("service/accountd").unwrap().unwrap();
        let st = pool.stat(storage, sumi_kurafs::ROOT_OBJ).unwrap();
        assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o700));
        let kind = pool
            .volumes()
            .unwrap()
            .into_iter()
            .find(|v| v.name == "service/accountd")
            .map(|v| v.kind);
        assert_eq!(kind, Some(VolumeKind::Service));
        let a = &seed.accounts;
        for (name, want) in [
            ("passwd", a.passwd.as_bytes()),
            ("group", a.group.as_bytes()),
            ("hashes", a.hashes.as_bytes()),
            ("retired", &b""[..]),
        ] {
            let got = file(&mut pool, "service/accountd", name);
            assert!(got.0 == want, "{name}");
            assert_eq!((got.1, got.2, got.3), (0, 0, 0o600), "{name}");
        }
        for (name, want) in [
            ("passwd", a.passwd.as_bytes()),
            ("group", a.group.as_bytes()),
            ("console.conf", &seed.console_conf[..]),
        ] {
            let got = file(&mut pool, "etc", name);
            assert!(got.0 == want, "{name}");
            assert_eq!((got.1, got.2, got.3), (0, 0, 0o644), "{name}");
        }
        std::fs::remove_file(&p).unwrap();
    }

    /// Phase 11 milestone 3, Task 9: a seed's other `/etc` files (the login images' `net.conf`
    /// and `hosts`) are on the new disk, each `0/0/0o644`, beside the record and
    /// `console.conf`; a seed without any leaves `/etc` with those three alone; a name that is
    /// no plain file name, or one the seed writes itself, is refused before the disk's file is
    /// made.
    #[test]
    fn seeded_pool_holds_the_seeds_etc_files() {
        let p = temp("seeded-etc");
        let mut seed = test_seed();
        seed.etc_files = crate::image::login_etc_files(crate::image::Ramdisk::Login);
        assert!(!seed.etc_files.is_empty());
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed).unwrap();
        assert!(check_image(&p).unwrap().is_clean());
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        for (name, want) in &seed.etc_files {
            let got = file(&mut pool, "etc", name);
            assert!(&got.0 == want, "{name}");
            assert_eq!((got.1, got.2, got.3), (0, 0, 0o644), "{name}");
        }
        let got = file(&mut pool, "etc", "console.conf");
        assert!(got.0 == seed.console_conf);
        drop(pool);
        std::fs::remove_file(&p).unwrap();

        let p = temp("seeded-no-etc");
        make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &test_seed()).unwrap();
        let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
        let etc = pool.volume("etc").unwrap().unwrap();
        for name in ["net.conf", "hosts", "models.toml"] {
            let there = pool
                .lookup(etc, sumi_kurafs::ROOT_OBJ, name.as_bytes())
                .unwrap();
            assert!(there.is_none(), "{name}");
        }
        drop(pool);
        std::fs::remove_file(&p).unwrap();

        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "a\0b",
            "passwd",
            "group",
            "console.conf",
        ] {
            let p = temp("seeded-etc-bad");
            let _ = std::fs::remove_file(&p);
            let mut seed = test_seed();
            seed.etc_files = vec![(bad.to_string(), b"x\n".to_vec())];
            let e = make_image(&p, KURA_DISK_BYTES, false, 1_000_000_000, &seed)
                .err()
                .unwrap_or_else(|| panic!("{bad:?} was written"));
            assert!(e.contains("is refused"), "{bad:?}: {e}");
            assert!(!p.exists(), "{bad:?}");
        }
    }

    /// KuraFS 6M-2, the `normal-noaccounts` boot: removing the account record from a test
    /// boot's disk leaves `service/accountd` empty and everything else (the public copies,
    /// `console.conf`) as it was, in a clean pool; any disk outside the test boots' folders,
    /// the run disk included, is refused before it is opened, its bytes unchanged.
    #[test]
    fn the_account_record_is_removed_only_from_a_test_boot_s_disk() {
        let root = temp("record-root");
        let _ = std::fs::remove_dir_all(&root);
        let seed = test_seed();
        for dir in ["target/sumi/boots/one", "target/arm-boots/two"] {
            let disk = root.join(dir).join("disk.img");
            make_image(&disk, 40 << 20, true, 1_000_000_000, &seed).unwrap();
            remove_account_record(&root, &disk).unwrap();
            assert!(check_image(&disk).unwrap().is_clean(), "{dir}");
            let mut pool = open_pool(&disk, Mode::ReadOnly).unwrap();
            let storage = pool.volume("service/accountd").unwrap().unwrap();
            for name in ["passwd", "group", "hashes", "retired"] {
                let found = pool.lookup(storage, sumi_kurafs::ROOT_OBJ, name.as_bytes());
                assert_eq!(found.unwrap(), None, "{dir}: {name}");
            }
            assert!(file(&mut pool, "etc", "passwd").0 == seed.accounts.passwd.as_bytes());
            assert!(file(&mut pool, "etc", "console.conf").0 == seed.console_conf);
            drop(pool);
            // Again: nothing left to remove is no error.
            remove_account_record(&root, &disk).unwrap();
        }
        for dir in [
            "run",
            "target/sumi/boots/../../../run",
            "target/sumi",
            "target/sumi/boots-x/one",
            "target/arm-boots2/one",
            "elsewhere",
        ] {
            let disk = root.join(dir).join("disk.img");
            std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
            make_image(&disk, 40 << 20, true, 1_000_000_000, &seed).unwrap();
            let before = std::fs::read(&disk).unwrap();
            let e = remove_account_record(&root, &disk).unwrap_err();
            assert!(e.contains("only on a test boot's disk"), "{dir}: {e}");
            assert!(std::fs::read(&disk).unwrap() == before, "{dir}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn bad_system_disk_changes_only_the_disposable_second_stage() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let seed = test_seed();
        let sys = [
            sys_file("etc/services.conf", 0o644, b"# stage two\n"),
            sys_file("etc/image", 0o644, b"sumi system image 1\n"),
        ];
        for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
            let disk = root.join(crate::boot_parent(guest)).join("one/disk.img");
            make_image(&disk, 40 << 20, true, 1_000_000_000, &seed).unwrap();
            sync_sys(&disk, &sys, now_ns()).unwrap();
            let changed = bad_system_disk(root, &disk, &sys).unwrap();
            assert_eq!(changed[0].data, b"\xff stage two\n");
            assert_eq!(changed[1], sys[1]);
            assert_sys_is(&disk, &changed);
            let mut pool = open_pool(&disk, Mode::ReadOnly).unwrap();
            assert!(
                file(&mut pool, ACCOUNTD_STORAGE, "passwd").0 == seed.accounts.passwd.as_bytes()
            );
        }
        for outside in ["other/disk.img", "target/arm-boots/../other/disk.img"] {
            let error = bad_system_disk(root, &root.join(outside), &sys).unwrap_err();
            assert!(error.contains("only on a test boot's disk"));
        }
    }

    /// KuraFS 6M-3b-2, the `normal-firstboot` boots: a test boot's disk made a first-boot
    /// disk is a clean fresh installation with `console.conf` and no record, never marked; the
    /// cut's holds the accounts as `accountd`'s record and its copies, still fresh and
    /// unmarked. Any disk outside the test boots' folders is refused before it is touched.
    #[test]
    fn a_first_boot_disk_is_made_only_on_a_test_boot_s_disk() {
        let root = temp("firstboot-root");
        let _ = std::fs::remove_dir_all(&root);
        let seed = test_seed();
        let disk = root.join("target/sumi/boots/fb/disk.img");
        make_image(&disk, 40 << 20, true, 1_000_000_000, &seed).unwrap();
        first_boot_disk(&root, &disk, &seed.console_conf, None).unwrap();
        assert!(check_image(&disk).unwrap().is_clean());
        let mut pool = open_pool(&disk, Mode::ReadOnly).unwrap();
        let r = pool.install_record().unwrap();
        assert!(r.fresh && r.provisioned.is_none() && r.default_system.is_some());
        assert_eq!(pool.volume("service/accountd").unwrap(), None);
        assert!(file(&mut pool, "etc", "console.conf").0 == seed.console_conf);
        let etc = pool.volume("etc").unwrap().unwrap();
        let passwd = pool.lookup(etc, sumi_kurafs::ROOT_OBJ, b"passwd").unwrap();
        assert_eq!(passwd, None);
        drop(pool);
        let cut = root.join("target/arm-boots/cut/disk.img");
        std::fs::create_dir_all(cut.parent().unwrap()).unwrap();
        first_boot_disk(&root, &cut, &seed.console_conf, Some(&seed.accounts)).unwrap();
        assert!(check_image(&cut).unwrap().is_clean());
        let mut pool = open_pool(&cut, Mode::ReadOnly).unwrap();
        let r = pool.install_record().unwrap();
        assert!(r.fresh && r.provisioned.is_none());
        let a = &seed.accounts;
        for (name, want) in [
            ("passwd", a.passwd.as_bytes()),
            ("group", a.group.as_bytes()),
            ("hashes", a.hashes.as_bytes()),
            ("retired", &b""[..]),
        ] {
            assert!(
                file(&mut pool, "service/accountd", name).0 == want,
                "{name}"
            );
        }
        assert!(file(&mut pool, "etc", "passwd").0 == a.passwd.as_bytes());
        assert!(file(&mut pool, "etc", "console.conf").0 == seed.console_conf);
        drop(pool);
        for dir in [
            "run",
            "target/sumi/boots/../../../run",
            "target/sumi/boots-x/one",
        ] {
            let disk = root.join(dir).join("disk.img");
            std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
            make_image(&disk, 40 << 20, true, 1_000_000_000, &seed).unwrap();
            let before = std::fs::read(&disk).unwrap();
            let e = first_boot_disk(&root, &disk, &seed.console_conf, None).unwrap_err();
            assert!(e.contains("only on a test boot's disk"), "{dir}: {e}");
            assert!(std::fs::read(&disk).unwrap() == before, "{dir}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    use crate::image::SysFile;

    pub(super) fn sys_file(path: &str, mode: u16, data: &[u8]) -> SysFile {
        SysFile {
            path: path.into(),
            mode,
            data: data.to_vec(),
        }
    }

    /// Bytes that are not all alike, `len` of them, from `seed`.
    pub(super) fn bytes(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31) ^ seed)
            .collect()
    }

    /// A `/sys` as a build makes one, small: programs, two files with two names each (R92), a
    /// file of several extents, an inline one, an empty one, nested folders.
    pub(super) fn sys_list() -> Vec<SysFile> {
        let so = bytes(9000, 1);
        let tcc = bytes(20000, 2);
        vec![
            sys_file("etc/image", 0o644, b"sumi system image 1\n"),
            sys_file("bin/tool", 0o755, &bytes(300_000, 3)),
            sys_file("services/accountd", 0o755, &bytes(5000, 4)),
            sys_file("share/test/prog", 0o755, &bytes(100, 5)),
            sys_file("share/doc/a/b.txt", 0o644, b"read me\n"),
            sys_file("share/empty", 0o644, b""),
            sys_file("lib/libc.so", 0o755, &so),
            sys_file("lib/ld-musl-x86_64.so.1", 0o755, &so),
            sys_file("etc/ld-musl-x86_64.path", 0o644, b"/sys/lib\n"),
            sys_file("bin/tcc", 0o755, &tcc),
            sys_file("bin/cc", 0o755, &tcc),
        ]
    }

    /// One object of a volume, as [`tree`] lists it.
    pub(super) struct Item {
        pub(super) obj: ObjId,
        pub(super) st: Stat,
        pub(super) data: Vec<u8>,
    }

    fn read_all(pool: &mut KuraPool, vol: VolId, obj: ObjId, size: u64) -> Vec<u8> {
        let mut buf = vec![0u8; size as usize];
        let n = pool.read(vol, obj, 0, &mut buf).unwrap();
        assert_eq!(n as u64, size);
        buf
    }

    /// Every object of volume `vol` of the disk at `p` below its root, by path.
    pub(super) fn tree(p: &Path, vol: &str) -> BTreeMap<String, Item> {
        let mut pool = open_pool(p, Mode::ReadOnly).unwrap();
        let vol = pool.volume(vol).unwrap().unwrap();
        let mut out = BTreeMap::new();
        let mut dirs = vec![(String::new(), ROOT_OBJ)];
        while let Some((at, dir)) = dirs.pop() {
            let mut start = 0;
            loop {
                let page = pool.read_dir(vol, dir, start, 64).unwrap();
                for e in page.entries {
                    let name = String::from_utf8(e.name).unwrap();
                    let path = if at.is_empty() {
                        name
                    } else {
                        format!("{at}/{name}")
                    };
                    let st = pool.stat(vol, e.obj).unwrap();
                    let data = if st.kind == ObjKind::File {
                        read_all(&mut pool, vol, e.obj, st.size)
                    } else {
                        dirs.push((path.clone(), e.obj));
                        Vec::new()
                    };
                    out.insert(
                        path,
                        Item {
                            obj: e.obj,
                            st,
                            data,
                        },
                    );
                }
                match page.next {
                    Some(next) => start = next,
                    None => break,
                }
            }
        }
        out
    }

    /// The files of `tree`, by path.
    fn files_of(tree: &BTreeMap<String, Item>) -> Vec<&str> {
        tree.iter()
            .filter(|(_, i)| i.st.kind == ObjKind::File)
            .map(|(p, _)| p.as_str())
            .collect()
    }

    /// Asserts that `sys` of the disk at `p` holds `files` and nothing else: bytes, mode,
    /// owner 0/0, each directory `0/0/0o755`; and that the pool checks clean.
    pub(super) fn assert_sys_is(p: &Path, files: &[SysFile]) {
        assert_volume_is(p, "sys", files);
    }

    /// [`assert_sys_is`] for the volume `vol`.
    pub(super) fn assert_volume_is(p: &Path, vol: &str, files: &[SysFile]) {
        let got = tree(p, vol);
        let mut want: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        want.sort();
        assert_eq!(files_of(&got), want);
        for f in files {
            let item = &got[&f.path];
            assert!(item.data == f.data, "{}: bytes", f.path);
            let owner = (item.st.uid, item.st.gid, item.st.mode);
            assert_eq!(owner, (0, 0, u32::from(f.mode)), "{}", f.path);
        }
        for (path, item) in got.iter().filter(|(_, i)| i.st.kind == ObjKind::Dir) {
            let owner = (item.st.uid, item.st.gid, item.st.mode);
            assert_eq!(owner, (0, 0, 0o755), "{path}");
        }
        assert!(check_image(p).unwrap().is_clean());
    }

    fn kind_of(p: &Path, name: &str) -> Option<VolumeKind> {
        volumes(p)
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, k)| k)
    }

    /// Applications reach a new disk once: a later seed or /sys sync changes nothing.
    #[test]
    fn desktop_applications_are_seeded_only_once() {
        let p = temp("desktop-apps");
        let mut initial = seed();
        initial.applications = vec![
            sys_file("Edit.app/app.toml", 0o644, b"manifest"),
            sys_file("Edit.app/bin/Edit", 0o755, &bytes(300_000, 3)),
            sys_file("Edit.app/resources/icon.svg", 0o644, b"icon"),
        ];
        make_image(&p, KURA_DISK_BYTES, false, 1, &initial).unwrap();
        let mut later = seed();
        later.applications = vec![sys_file("Edit.app/bin/Edit", 0o755, b"replacement")];
        make_image(&p, KURA_DISK_BYTES, false, 2, &later).unwrap();
        sync_sys(&p, &sys_list(), 3).unwrap();
        let got = tree(&p, "applications");
        assert_eq!(files_of(&got).len(), initial.applications.len());
        for file in initial.applications {
            let item = &got[&file.path];
            assert!(item.data == file.data);
            assert_eq!(
                (item.st.uid, item.st.gid, item.st.mode),
                (0, 0, u32::from(file.mode))
            );
        }
        assert!(check_image(&p).unwrap().is_clean());
        std::fs::remove_file(p).unwrap();
    }

    /// Phase 10 stage 4, Task 6: a new pool's `sys` gets every file of the list, with its bytes
    /// and mode, owner 0/0; a file with two names is two files (R92). The volume is sealed.
    #[test]
    fn sync_writes_a_fresh_sys() {
        let p = temp("sync-fresh");
        make_image(&p, KURA_DISK_BYTES, true, 1_000_000_000, &seed()).unwrap();
        let files = sys_list();
        let report = sync_sys(&p, &files, 2_000_000_000).unwrap();
        assert_eq!(
            report,
            SyncReport {
                written: files.len(),
                removed: 0,
                kept: 0
            }
        );
        assert_sys_is(&p, &files);
        assert_eq!(kind_of(&p, "sys"), Some(VolumeKind::Sealed));
        let got = tree(&p, "sys");
        assert_ne!(got["bin/cc"].obj, got["bin/tcc"].obj, "two files");
        assert_ne!(
            got["lib/libc.so"].obj, got["lib/ld-musl-x86_64.so.1"].obj,
            "two files"
        );
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn sync_alias_refresh_keeps_ids_modes_and_unmodified_versions() {
        let p = temp("sync-alias");
        make_image(&p, KURA_DISK_BYTES, true, 1_000_000_000, &seed()).unwrap();
        let mut files = sys_list();
        files.reverse();
        files.iter_mut().find(|f| f.path == "bin/cc").unwrap().mode = 0o750;
        sync_sys(&p, &files, 2_000_000_000).unwrap();
        assert_sys_is(&p, &files);
        let before = tree(&p, "sys");
        let refs = |items: &BTreeMap<String, Item>, left: &str, right: &str| {
            let mut pool = open_pool(&p, Mode::ReadOnly).unwrap();
            let vol = pool.volume("sys").unwrap().unwrap();
            [left, right].map(|name| {
                pool.file_reference(vol, items[name].obj, 0)
                    .unwrap()
                    .unwrap()
            })
        };
        for (src, alias) in [
            ("bin/tcc", "bin/cc"),
            ("lib/libc.so", "lib/ld-musl-x86_64.so.1"),
        ] {
            let [a, b] = refs(&before, src, alias);
            assert_eq!(a, b);
            assert_eq!(a.1, 2);
            assert_ne!(before[src].obj, before[alias].obj);
        }
        files.iter_mut().find(|f| f.path == "bin/cc").unwrap().data[0] ^= 0x55;
        let report = sync_sys(&p, &files, 3_000_000_000).unwrap();
        assert_eq!(report.written, 1);
        assert_sys_is(&p, &files);
        let after = tree(&p, "sys");
        let [a, b] = refs(&after, "bin/tcc", "bin/cc");
        assert_ne!(a.0, b.0);
        assert_eq!((a.1, b.1), (1, 1));
        for (name, old) in &before {
            assert_eq!(old.obj, after[name].obj);
            let generation = after[name].st.data_gen;
            if name == "bin/cc" {
                assert!(generation > old.st.data_gen);
            } else {
                assert_eq!(generation, old.st.data_gen);
            }
        }
        assert!(check_image(&p).unwrap().is_clean());
        std::fs::remove_file(&p).unwrap();
    }

    /// A second sync rewrites only what changed: a file of new bytes gets a new data generation
    /// (a new version, R87), the others keep theirs; a file whose mode alone changed keeps its
    /// bytes and generation.
    #[test]
    fn sync_rewrites_only_changed_files() {
        let p = temp("sync-changed");
        make_image(&p, KURA_DISK_BYTES, true, 1_000_000_000, &seed()).unwrap();
        let mut files = sys_list();
        sync_sys(&p, &files, 2_000_000_000).unwrap();
        let before = tree(&p, "sys");
        let changed = "bin/tool";
        let at = files.iter().position(|f| f.path == changed).unwrap();
        files[at].data = bytes(250_000, 9);
        let report = sync_sys(&p, &files, 3_000_000_000).unwrap();
        let n = files.len();
        assert_eq!(
            report,
            SyncReport {
                written: 1,
                removed: 0,
                kept: n - 1
            }
        );
        assert_sys_is(&p, &files);
        let after = tree(&p, "sys");
        assert!(after[changed].st.data_gen > before[changed].st.data_gen);
        assert_eq!(after[changed].obj, before[changed].obj);
        for f in files.iter().filter(|f| f.path != changed) {
            let (a, b) = (&after[&f.path].st, &before[&f.path].st);
            assert_eq!(
                (a.data_gen, a.mtime_ns),
                (b.data_gen, b.mtime_ns),
                "{}",
                f.path
            );
        }
        // A mode alone: written, the bytes untouched.
        let doc = files
            .iter()
            .position(|f| f.path == "share/doc/a/b.txt")
            .unwrap();
        files[doc].mode = 0o600;
        let report = sync_sys(&p, &files, 4_000_000_000).unwrap();
        assert_eq!((report.written, report.kept), (1, n - 1));
        assert_sys_is(&p, &files);
        let again = tree(&p, "sys");
        let doc = &files[doc].path;
        assert_eq!(again[doc].st.data_gen, after[doc].st.data_gen);
        std::fs::remove_file(&p).unwrap();
    }

    /// A file left out of the list is gone, and so is each directory it leaves empty; a
    /// directory that still holds a listed file stays.
    #[test]
    fn sync_removes_files_gone_from_the_image() {
        let p = temp("sync-removed");
        make_image(&p, KURA_DISK_BYTES, true, 1_000_000_000, &seed()).unwrap();
        let mut files = sys_list();
        sync_sys(&p, &files, 2_000_000_000).unwrap();
        files.retain(|f| f.path != "share/doc/a/b.txt" && f.path != "bin/cc");
        let report = sync_sys(&p, &files, 3_000_000_000).unwrap();
        assert_eq!(
            report,
            SyncReport {
                written: 0,
                removed: 2,
                kept: files.len()
            }
        );
        assert_sys_is(&p, &files);
        let got = tree(&p, "sys");
        for gone in ["share/doc/a/b.txt", "share/doc/a", "share/doc", "bin/cc"] {
            assert!(!got.contains_key(gone), "{gone}");
        }
        for kept in ["share", "share/test", "bin", "bin/tcc"] {
            assert!(got.contains_key(kept), "{kept}");
        }
        std::fs::remove_file(&p).unwrap();
    }

    /// The other volumes of a disk are not touched: a home's file and `/etc/passwd` read back
    /// byte for byte, of the same generation and times.
    #[test]
    fn sync_keeps_other_volumes() {
        let p = temp("sync-others");
        make_image(&p, KURA_DISK_BYTES, true, 1_000_000_000, &test_seed()).unwrap();
        add_home_file(&p, b"the owner's notes\n");
        let homes_before = tree(&p, "home/jeff");
        let etc_before = tree(&p, "etc");
        sync_sys(&p, &sys_list(), 3_000_000_000).unwrap();
        for (vol, before) in [("home/jeff", &homes_before), ("etc", &etc_before)] {
            let after = tree(&p, vol);
            assert_eq!(
                after.keys().collect::<Vec<_>>(),
                before.keys().collect::<Vec<_>>()
            );
            for (path, item) in &after {
                let was = &before[path];
                assert!(item.data == was.data, "{vol}/{path}");
                assert_eq!(item.st, was.st, "{vol}/{path}");
            }
        }
        assert_eq!(tree(&p, "home/jeff")["notes"].data, b"the owner's notes\n");
        assert!(tree(&p, "etc")["passwd"].data == test_seed().accounts.passwd.as_bytes());
        assert!(check_image(&p).unwrap().is_clean());
        std::fs::remove_file(&p).unwrap();
    }

    /// Adds the home volume `home/jeff` (`1000/1000/0o700`) with the file `notes`, and commits.
    pub(super) fn add_home_file(p: &Path, data: &[u8]) {
        let mut pool = open_pool(p, Mode::ReadWrite).unwrap();
        let home = Owner {
            uid: 1000,
            gid: 1000,
            mode: 0o700,
        };
        let vol = pool
            .create_volume("home/jeff", [9; 16], VolumeKind::File, home, 1_500_000_000)
            .unwrap();
        let file = Owner {
            mode: 0o644,
            ..home
        };
        let obj = pool
            .create(vol, ROOT_OBJ, b"notes", ObjKind::File, file, 1_500_000_000)
            .unwrap();
        pool.write(vol, obj, 0, data, 1_500_000_000).unwrap();
        pool.commit(1_600_000_000).unwrap();
    }

    /// A disk as stage 3's `make_image` made it (by hand: today's makes [`USR_DIRS`]): the
    /// system volumes, `sys` empty and `usr` without directories, `var`'s, the seed. Its
    /// installation record names `sys` the default system, as today's `make_image` does: a
    /// disk without one is unservable and refused (owner ruling 2026-12-19,
    /// [`no_default_image`]).
    pub(super) fn stage3_image(p: &Path) {
        stage3_image_with(p, RUN_DISK_BYTES, Some(VolumeKind::Sealed));
    }

    /// [`stage3_image`], `bytes` long, with `sys` of kind `sys` or none at all: the shapes a
    /// test once made by removing `sys`, which 6L-2 refuses for the system a start serves.
    /// Only a sealed `sys` can be the default; the other shapes name none.
    pub(super) fn stage3_image_with(p: &Path, bytes: u64, sys: Option<VolumeKind>) {
        stage3_pool(p, bytes, sys, sys == Some(VolumeKind::Sealed));
    }

    /// [`stage3_image`] with no default system: a disk made before 6L-2, or one cut between
    /// `make_image`'s commit and its default. The guest serves nothing from it.
    pub(super) fn no_default_image(p: &Path) {
        stage3_pool(p, RUN_DISK_BYTES, Some(VolumeKind::Sealed), false);
    }

    fn stage3_pool(p: &Path, bytes: u64, sys: Option<VolumeKind>, default: bool) {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        let file = File::create(p).unwrap();
        file.set_len(bytes).unwrap();
        drop(file);
        let mut disk = FileDisk::open(p, true).unwrap();
        let (start, len) = gpt::write_one(&mut disk, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
        let part = Partition::new(disk, start, len).unwrap();
        let now = 1_000_000_000;
        let opts = FormatOptions {
            pool_uuid: [3; 16],
            device_uuid: [4; 16],
            install_uuid: [0x49; 16],
            now_ns: now,
        };
        let mut pool = Pool::format(part, &opts).unwrap();
        let root = Owner {
            uid: 0,
            gid: 0,
            mode: 0o755,
        };
        for (name, kind) in SYSTEM_VOLUMES {
            let kind = match (name, sys) {
                ("sys", None) => continue,
                ("sys", Some(sys)) => sys,
                _ => kind,
            };
            pool.create_volume(name, random16(), kind, root, now)
                .unwrap();
        }
        let var = pool.volume("var").unwrap().unwrap();
        for name in VAR_DIRS {
            pool.create(var, ROOT_OBJ, name.as_bytes(), ObjKind::Dir, root, now)
                .unwrap();
        }
        let seed = test_seed();
        write_record(&mut pool, &seed.accounts, now).unwrap();
        write_console_conf(&mut pool, &seed.console_conf, now).unwrap();
        pool.commit(now).unwrap();
        if default {
            let uuid = pool
                .volumes()
                .unwrap()
                .into_iter()
                .find(|v| v.name == NAMED_SYSTEM)
                .unwrap()
                .uuid;
            pool.set_default_system(uuid).unwrap();
        }
    }

    /// Review Focus 3: the owner's `run/disk.img` from stage 3 (an empty `sys`, no `/usr`
    /// directories, a home) gets `/sys` and [`USR_DIRS`], and the home is unchanged.
    #[test]
    fn sync_on_a_stage3_pool() {
        let p = temp("sync-stage3");
        stage3_image(&p);
        assert!(tree(&p, "sys").is_empty() && tree(&p, "usr").is_empty());
        add_home_file(&p, b"kept across the rebuild\n");
        let home_before = tree(&p, "home/jeff");
        let files = sys_list();
        let report = sync_sys(&p, &files, 2_000_000_000).unwrap();
        assert_eq!(
            (report.written, report.removed, report.kept),
            (files.len(), 0, 0)
        );
        assert_sys_is(&p, &files);
        let usr = tree(&p, "usr");
        for path in USR_DIRS {
            let st = usr[*path].st;
            assert_eq!(st.kind, ObjKind::Dir, "{path}");
            assert_eq!((st.uid, st.gid, st.mode), (0, 0, 0o755), "{path}");
        }
        let home = tree(&p, "home/jeff");
        assert_eq!(home.len(), home_before.len());
        assert!(home["notes"].data == b"kept across the rebuild\n");
        assert_eq!(home["notes"].st, home_before["notes"].st);
        std::fs::remove_file(&p).unwrap();
    }

    /// A pool without the volume `sys` used to get one. It has no default system (only a
    /// sealed `sys` could be it), so the guest serves nothing from it (owner ruling
    /// 2026-12-19): the sync refuses it with the way to recreate it, and writes nothing.
    #[test]
    fn sync_refuses_a_pool_without_sys_or_a_default() {
        let p = temp("sync-missing");
        stage3_image_with(&p, KURA_DISK_BYTES, None);
        assert_eq!(kind_of(&p, "sys"), None);
        let before = std::fs::read(&p).unwrap();
        let e = sync_sys(&p, &sys_list(), 2_000_000_000).unwrap_err();
        assert!(e.contains("names no default system"), "{e}");
        assert!(e.contains("must be recreated"), "{e}");
        assert!(e.contains("move it to a safe place first"), "{e}");
        assert_eq!(kind_of(&p, "sys"), None);
        assert!(std::fs::read(&p).unwrap() == before);
        std::fs::remove_file(&p).unwrap();
    }

    /// A sync whose changes do not fit the pool's free space before a commit (every file
    /// rewritten while the old bytes are still kept) commits and tries again, and succeeds
    /// within [`SYNC_RETRIES`].
    #[test]
    fn sync_retries_when_full() {
        sync_full("sync-full", false);
    }

    #[test]
    fn sync_retries_when_full_preserves_history_under_cross_kind_pressure() {
        sync_full("sync-full-history", true);
    }

    fn sync_full(name: &str, cross_kind: bool) {
        let p = temp(name);
        make_image(&p, 40 << 20, true, 1_000_000_000, &seed()).unwrap();
        let usable = {
            let pool = open_pool(&p, Mode::ReadOnly).unwrap();
            let u = pool.usage();
            (u.free_blocks - u.margin_blocks) * 4096
        };
        // One generation fits, two do not. At 1/11 per file the short
        // kind has pending blocks (R18). At 1/10 the rewrite also needs
        // places held by another kind. Ordinary pools keep history (A10).
        let each = (usable / if cross_kind { 10 } else { 11 }) as usize;
        let list = |seed: u8| -> Vec<SysFile> {
            (0..6u8)
                .map(|i| sys_file(&format!("share/big{i}"), 0o644, &bytes(each, seed ^ i)))
                .collect()
        };
        let first = list(0x10);
        sync_sys(&p, &first, 2_000_000_000).unwrap();
        assert_sys_is(&p, &first);
        let before = open_pool(&p, Mode::ReadOnly).unwrap().last_commit();
        let second = list(0x80);
        let mut now = 3_000_000_000;
        if cross_kind {
            // Build sync can publish partial progress. Each of the first five
            // passes replaces one file before meeting the next pressure point.
            let mut expected = list(0x10);
            for i in 1..6 {
                let start = open_pool(&p, Mode::ReadOnly).unwrap().last_commit();
                let error = sync_sys(&p, &second, now).unwrap_err();
                assert!(
                    error.ends_with(&format!(
                        "share/big{i}: NoSpace. Retained pool rewind points hold space this write needs. \
                         Named snapshots are separate."
                    )),
                    "{error}"
                );
                expected[i - 1].data.clone_from(&second[i - 1].data);
                assert_sys_is(&p, &expected);
                let mut pool = open_pool(&p, Mode::ReadWrite).unwrap();
                assert!(pool.kept_roots().iter().any(|h| h.commit == start));
                if i == 1 {
                    // Same retained roots, but even their release cannot
                    // accommodate this request. A failed refresh never commits.
                    let mut larger = list(0x80);
                    larger[1].data.resize(each * 4, 0x80);
                    let before = pool.last_commit();
                    assert_eq!(
                        sync_pool(&mut pool, &larger, now, Scope::SysOnly).unwrap_err(),
                        "share/big1: NoSpace"
                    );
                    assert_eq!(pool.last_commit(), before);
                    drop(pool);
                    pool = open_pool(&p, Mode::ReadWrite).unwrap();
                }
                for _ in 0..64 {
                    now += 30_000_000_000;
                    pool.commit(now).unwrap();
                }
                assert!(pool.kept_roots().iter().all(|h| h.commit > start));
            }
        }
        let report = sync_sys(&p, &second, now).unwrap();
        let expected = if cross_kind { (1, 5) } else { (6, 0) };
        assert_eq!((report.written, report.kept), expected);
        assert_sys_is(&p, &second);
        let after = open_pool(&p, Mode::ReadOnly).unwrap().last_commit();
        assert!(
            after > before + 1,
            "no commit before the last: {before} {after}"
        );
        std::fs::remove_file(&p).unwrap();
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = temp(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn startup_disk_stays_missing_and_locked() {
        let root = temp_dir("missing-startup");
        let disk = run_disk_path(&root);
        let (guard, selected) = lock_run_disk(&disk).unwrap();
        assert_eq!(selected, None);
        assert!(!disk.exists());
        let other = File::open(disk.with_extension("img.lock")).unwrap();
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
        drop(guard);
        other.try_lock().unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn startup_disk_is_passed_through_even_when_blank_damaged_or_legacy() {
        let root = temp_dir("existing-startup");
        let disk = run_disk_path(&root);
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        for bytes in [
            vec![0; SECTOR],
            b"truncated".to_vec(),
            b"SUMI".repeat(1 << 20),
        ] {
            fs::write(&disk, &bytes).unwrap();
            let (_guard, selected) = lock_run_disk(&disk).unwrap();
            assert_eq!(selected, Some(disk.as_path()));
            assert!(fs::read(&disk).unwrap() == bytes);
            assert!(!disk.with_extension("img.old").exists());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn startup_disk_errors_are_distinct_from_absence() {
        let root = temp_dir("broken-startup");
        let disk = run_disk_path(&root);
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("missing.img", &disk).unwrap();
        assert!(lock_run_disk(&disk).is_err());
        assert!(disk.is_symlink());
        assert!(!disk.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn worktrees_never_sync_sys_into_another_checkout() {
        let root = Path::new("/x/os/.worktrees/w");
        assert_eq!(run_disk_path(root), root.join("run/disk.img"));
        assert_ne!(run_disk_path(root), run_disk_path(Path::new("/x/os")));
    }

    #[test]
    fn maintenance_blocks_check_refresh_and_image_reuse_on_either_side() {
        use sumi_kurafs::{BLOCK, format::history::fence_blocks};
        let root = temp_dir("maintenance");
        let path = run_disk_path(&root);
        make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
        let mut disk = FileDisk::open(&path, true).unwrap();
        let (start, len) = gpt::find(&mut disk, &KURA_POOL_TYPE).unwrap().unwrap();
        for at in fence_blocks(len / BLOCK as u64) {
            let offset = start + at * BLOCK as u64;
            let mut clear = [0; BLOCK];
            disk.read(offset, &mut clear).unwrap();
            let mut torn = clear;
            torn[32] = 1;
            disk.write(offset, &torn).unwrap();
            disk.flush().unwrap();
            let before = fs::read(&path).unwrap();
            for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
                let (_lock, selected) = RunMode::Recovery
                    .attach(guest, &path, Some(&sys_list()))
                    .unwrap();
                assert_eq!(selected, Some(path.as_path()));
                assert!(fs::read(&path).unwrap() == before);
            }
            assert!(check_image(&path).is_err());
            assert!(sync_sys(&path, &[], 2).is_err());
            assert!(keep_run_disk(&root, 2, &seed()).is_err());
            assert!(make_image(&path, KURA_DISK_BYTES, false, 2, &seed()).is_err());
            assert!(fs::read(&path).unwrap() == before);
            disk.write(offset, &clear).unwrap();
            disk.flush().unwrap();
            assert!(check_image(&path).unwrap().is_clean());
        }
        drop(disk);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn recognised_kura_partition_is_never_reseeded_on_open_failure() {
        use sumi_kurafs::BLOCK;
        use sumi_kurafs::format::Label;

        let root = temp_dir("unsupported-run");
        let path = run_disk_path(&root);
        let old = path.with_extension("img.old");
        make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
        let mut disk = FileDisk::open(&path, true).unwrap();
        let (start, len) = gpt::find(&mut disk, &KURA_POOL_TYPE).unwrap().unwrap();
        let mut bytes = [0; BLOCK];
        disk.read(start, &mut bytes).unwrap();
        let mut label = Label::decode(&bytes).unwrap();
        label.version += 1;
        for (replacement, reason) in [(label.encode(), "Unsupported"), ([0; BLOCK], "NotKura")] {
            for at in [start, start + len - BLOCK as u64] {
                disk.write(at, &replacement).unwrap();
            }
            disk.flush().unwrap();
            let before = fs::read(&path).unwrap();
            for backup in [false, true] {
                if backup {
                    fs::write(&old, b"existing backup").unwrap();
                }
                let error = keep_run_disk(&root, 2, &seed()).unwrap_err();
                assert!(
                    error.contains("left as it is") && error.contains(reason),
                    "{error}"
                );
                assert!(sync_sys(&path, &[], 2).unwrap_err().contains(reason));
                assert!(check_image(&path).unwrap_err().contains(reason));
                assert!(make_image(&path, KURA_DISK_BYTES, false, 2, &seed()).is_err());
                assert!(fs::read(&path).unwrap() == before);
                if backup {
                    assert_eq!(fs::read(&old).unwrap(), b"existing backup");
                    fs::remove_file(&old).unwrap();
                } else {
                    assert!(!old.exists());
                }
            }
        }
        drop(disk);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn revisions_are_refused_before_refresh_or_replacement() {
        use sumi_kurafs::{
            BLOCK,
            format::{FORMAT_VERSION, Label},
        };

        let root = temp_dir("revisions");
        let path = run_disk_path(&root);
        make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
        let mut disk = FileDisk::open(&path, true).unwrap();
        let (start, len) = gpt::find(&mut disk, &KURA_POOL_TYPE).unwrap().unwrap();
        let mut bytes = [0; BLOCK];
        disk.read(start, &mut bytes).unwrap();
        let label = Label::decode(&bytes).unwrap();
        let encode = |version| Label { version, ..label }.encode();
        for other in [FORMAT_VERSION - 1, FORMAT_VERSION + 1] {
            for (a, b) in [
                (other, other),
                (FORMAT_VERSION, other),
                (other, FORMAT_VERSION),
            ] {
                disk.write(start, &encode(a)).unwrap();
                disk.write(start + len - BLOCK as u64, &encode(b)).unwrap();
                disk.flush().unwrap();
                let before = fs::read(&path).unwrap();
                for reason in [
                    check_image(&path).unwrap_err(),
                    sync_sys(&path, &[], 2).unwrap_err(),
                    keep_run_disk(&root, 2, &seed()).unwrap_err(),
                    make_image(&path, KURA_DISK_BYTES, false, 2, &seed()).unwrap_err(),
                ] {
                    assert!(
                        reason.contains("Unsupported")
                            && reason.contains(&format!("{FORMAT_VERSION:#010x}")),
                        "{reason}"
                    );
                }
                assert!(fs::read(&path).unwrap() == before);
                assert!(!path.with_extension("img.old").exists());
            }
        }
        drop(disk);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_gpt_signatures_never_authorize_run_disk_replacement() {
        let root = temp_dir("missing-gpt");
        let path = run_disk_path(&root);
        make_image(&path, 40 << 20, true, 1, &seed()).unwrap();
        let mut disk = FileDisk::open(&path, true).unwrap();
        disk.write(0, &[0; SECTOR * 2]).unwrap();
        disk.write(disk.size() - SECTOR as u64, &[0; SECTOR])
            .unwrap();
        disk.flush().unwrap();
        let before = fs::read(&path).unwrap();
        assert!(keep_run_disk(&root, 2, &seed()).is_err());
        assert!(fs::read(&path).unwrap() == before);
        assert!(!path.with_extension("img.old").exists());
        drop(disk);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn legacy_recognition_requires_the_whole_image() {
        let root = temp_dir("legacy-sectors");
        let path = run_disk_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = vec![0; 4 << 20];
        for (i, sector) in bytes.chunks_exact_mut(SECTOR).enumerate() {
            sector[..4].copy_from_slice(b"SUMI");
            sector[4..8].copy_from_slice(&(i as u32).to_le_bytes());
        }
        fs::write(&path, &bytes).unwrap();
        assert!(legacy_disk(&path).unwrap());
        *bytes.last_mut().unwrap() = 1;
        fs::write(&path, &bytes).unwrap();
        assert!(keep_run_disk(&root, 2, &seed()).is_err());
        assert!(fs::read(&path).unwrap() == bytes);
        assert!(!path.with_extension("img.old").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_foreign_run_disk_is_kept_as_old() {
        let main = temp_dir("foreign-run");
        let disk = run_disk_path(&main);
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        let sumi = b"SUMI".repeat(4 << 20 >> 2);
        std::fs::write(&disk, &sumi).unwrap();
        let old = std::fs::read(&disk).unwrap();
        let (path, message) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        assert_eq!(path, disk);
        let message = message.unwrap();
        assert!(message.contains("run/disk.img.old"), "{message}");
        assert!(
            message.contains("no Kura disk of this version"),
            "{message}"
        );
        assert_eq!(std::fs::metadata(&disk).unwrap().len(), RUN_DISK_BYTES);
        assert!(check_image(&disk).unwrap().is_clean());
        assert!(std::fs::read(disk.with_extension("img.old")).unwrap() == old);
        std::fs::remove_dir_all(&main).unwrap();
    }

    /// A kept `.old` is never replaced: the owner moves it first (the final review's A).
    #[test]
    fn a_run_disk_old_is_never_replaced() {
        let main = temp_dir("old-kept");
        let disk = run_disk_path(&main);
        let old = disk.with_extension("img.old");
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        std::fs::write(&old, b"the owner's").unwrap();
        std::fs::write(&disk, b"again").unwrap();
        let e = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap_err();
        assert!(e.contains("run/disk.img.old"), "{e}");
        assert!(e.contains("move"), "{e}");
        assert_eq!(std::fs::read(&old).unwrap(), b"the owner's");
        assert_eq!(std::fs::read(&disk).unwrap(), b"again");
        std::fs::remove_dir_all(&main).unwrap();
    }

    /// A Kura disk that does not open for another reason than its format (here a truncated
    /// one: its partition table no longer fits) is left as it is, not renamed.
    #[test]
    fn a_damaged_run_disk_is_refused() {
        let main = temp_dir("damaged-run");
        let (disk, _) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        File::options()
            .write(true)
            .open(&disk)
            .unwrap()
            .set_len(RUN_DISK_BYTES / 2)
            .unwrap();
        let before = std::fs::read(&disk).unwrap();
        let e = keep_run_disk(&main, 2_000_000_000, &seed()).unwrap_err();
        assert!(e.contains("left as it is"), "{e}");
        assert!(std::fs::read(&disk).unwrap() == before);
        assert!(!disk.with_extension("img.old").exists());
        std::fs::remove_dir_all(&main).unwrap();
    }

    /// A run disk that cannot be read (here: no permission) is left as it is, not renamed.
    #[test]
    fn an_unreadable_run_disk_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let main = temp_dir("unreadable-run");
        let (disk, _) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        std::fs::set_permissions(&disk, std::fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&disk).is_ok() {
            // Run as root: the mode does not stop it, and there is nothing to test.
            eprintln!("an_unreadable_run_disk_is_refused: the disk still opens; skipped");
        } else {
            let e = keep_run_disk(&main, 2_000_000_000, &seed()).unwrap_err();
            assert!(e.contains("left as it is"), "{e}");
            assert!(!disk.with_extension("img.old").exists());
        }
        std::fs::set_permissions(&disk, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(check_image(&disk).unwrap().is_clean());
        std::fs::remove_dir_all(&main).unwrap();
    }

    #[test]
    fn a_kura_run_disk_is_kept() {
        let main = temp_dir("kept-run");
        let (disk, message) = keep_run_disk(&main, 1_000_000_000, &seed()).unwrap();
        assert_eq!(message, None);
        let before = std::fs::read(&disk).unwrap();
        let (again, message) = keep_run_disk(&main, 2_000_000_000, &seed()).unwrap();
        assert_eq!((again, message), (disk.clone(), None));
        assert!(std::fs::read(&disk).unwrap() == before);
        assert!(!disk.with_extension("img.old").exists());
        std::fs::remove_dir_all(&main).unwrap();
    }
}
