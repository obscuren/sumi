//! The start (crate docs, items 1 and 2): the wait for the wall clock, the pool on `/dev/blk0`'s
//! Kura partition opened read-write or, with `mount_read_only`, read-only (and then opted in to
//! keeping its findings in memory), with bounded retries of a transient failure and the
//! report of a start that gave no pool (6J-4a, `decide::next_step`), the files read from it,
//! the homes and the certificate folders made at start, and who gets Damage alerts (`privd`'s
//! policy, `admins.rs`). Rescue mode's start (6J-4b, [`mount_rescue`]): `/dev/blk0` opened
//! without `WRITE` and the pool read-only with nothing replayed (`rescue::open_read_only`), with
//! the same retries.

use std::process::ExitCode;
use std::time::SystemTime;

use sumi_kurafs::format::history::fence_blocks;
use sumi_kurafs::gpt::{self, GptError, KURA_POOL_TYPE};
use sumi_kurafs::{BLOCK, Disk, Mode, ObjKind, Owner, Partition, Pool, ROOT_OBJ};
use sumi_kurafs_serve::{Fs, Mono, SkelEntry};
use sumi_proto::Status;
use sumi_proto::storage::StorageReport;
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, clock_get, deadline_after, debug_format, debug_write, wall_clock_missing,
    wall_clock_wait,
};

use crate::admins::Admins;
use crate::blk::{BlkDisk, Channel, NORMAL_BLK_FLAGS, RESCUE_BLK_FLAGS, open_blk0};
use crate::decide::{NoPool, OPEN_TRIES, Replay, Step, before_open, classify, next_step, opened};
use crate::rescue::{RescueDisk, Served, open_read_only};

const SECOND: u64 = 1_000_000_000;
/// How long `/dev/blk0` may take to appear.
const BLK_WAIT_NS: u64 = 5 * SECOND;
/// How long the wall clock may take to be set (as `ramfsd`): longer than `clockd` itself may
/// take, 3.2 s when the clock's driver restarts (three tries of 1 s, 100 ms apart), or the first
/// files would be dated from 1970 just before the date came.
const CLOCK_WAIT_NS: u64 = 4 * SECOND;
/// `privd`'s policy: its `kura.maintenance` rule names who gets Damage alerts.
const POLICY: &str = "/boot/etc/policy.conf";
/// Where a new home's start files come from, and the ones it copies.
const SKEL: &str = "/boot/share/skel";
const SKEL_FILES: &[&str] = &[".config/fude/init"];
/// The most bytes read of a start file, or of the `etc` volume's `passwd` or `group`.
const FILE_MAX: u64 = 1 << 20;
/// The owner of what `kurafsd` makes itself (the test argument's marker's directories).
const SYSTEM_OWNER: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
/// The end of the line a start that gave no pool logs (R96; 6J-4a).
const UNTIL_RESCUE: &str = "nothing to log in to until the rescue console";
/// The end of the line a rescue start that gave no pool logs (6J-4b).
const NOTHING_TO_BROWSE: &str = "rescue: nothing to browse";
/// The test argument's marker file (ruling R62), below the volume `var`.
pub const TEST_MARKER: [&str; 3] = ["state", "kurafsd", "test-exit"];

/// The disk the pool is on: the Kura partition of `/dev/blk0`.
pub type PoolDisk = crate::device::Device;
/// The disk a rescue pool is on: the Kura partition of `/dev/blk0`, opened without `WRITE`,
/// below a disk that refuses every write (`rescue::ReadOnlyDisk`).
pub type RescuePoolDisk = RescueDisk<BlkDisk<Channel>>;

/// Nanoseconds since 1970 now (since boot while the system has no date).
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// The monotonic clock now, for the commit policy (`Fs::tick`): the one place `kurafsd` makes a
/// [`Mono`], so that [`now`] never becomes one.
pub fn mono() -> Mono {
    Mono(clock_get())
}

/// Sixteen random bytes: new identities (a history point, a clone's object).
pub fn random_id() -> Result<[u8; 16], Status> {
    let mut id = [0; 16];
    sumi_rt::random_get(&mut id).map_err(sumi_proto::from_error)?;
    Ok(id)
}

/// Waits until the kernel has the date or knows that there is none (`clockd`), so that the
/// first times given are right. [`now`] asks the kernel each time: a clock set later than this
/// wait is followed too.
pub fn wait_for_clock(log: Handle) {
    if wall_clock_wait(deadline_after(CLOCK_WAIT_NS)).is_none()
        && let Some(why) = wall_clock_missing()
    {
        let _ = debug_format(log, format_args!("{why}: file times count from 1970"));
    }
}

/// The pool, in `Fs`, read-only when `read_only` (the test argument), with its line logged;
/// else the report of the start that gave none, its cause logged once (crate docs, item 1). A
/// transient failure is tried again a bounded number of times first (`decide::next_step`),
/// and a sound pool that refuses writable admission is opened read-only instead. A
/// read-only mount keeps its findings in memory only (crate docs).
pub fn mount(log: Handle, read_only: bool) -> Result<Fs<PoolDisk>, StorageReport> {
    let pool = open_with_retries(log, UNTIL_RESCUE, |fallback| {
        open_disk_pool(if read_only || fallback {
            Mode::ReadOnly
        } else {
            Mode::ReadWrite
        })
    })?;
    let n = pool.last_commit();
    let ro = if pool.mode() == Mode::ReadOnly {
        ", read-only"
    } else {
        ""
    };
    let _ = debug_format(log, format_args!("pool on blk0 at commit {n}{ro}"));
    let uuid = pool.uuid();
    let mut fs = Fs::new(pool, uuid, random_id);
    // The start's own changes (homes) are timed from here.
    fs.tick(mono());
    if fs.pool().mode() == Mode::ReadOnly
        && let Err(s) = fs.observe_read_only_mount()
    {
        let _ = debug_format(
            log,
            format_args!("read-only findings not kept: {}", StatusName(s)),
        );
    }
    Ok(fs)
}

/// What `open` gives, tried again a bounded number of times while it fails transiently
/// (`decide::next_step`); else the report of the start that gave no pool, its cause logged
/// once, the line ending with `until`. `open`'s argument is whether it must open read-only:
/// false at first, true from the one fallback `Step::ReadOnly` asks for (logged), after which
/// the tries count afresh.
fn open_with_retries<P>(
    log: Handle,
    until: &str,
    mut open: impl FnMut(bool) -> Result<P, (NoPool, String)>,
) -> Result<P, StorageReport> {
    let mut tries = 0;
    let mut fallback = false;
    loop {
        let (no, why) = match open(fallback) {
            Ok(pool) => return Ok(pool),
            Err(failed) => failed,
        };
        tries += 1;
        let report = match next_step(no, tries) {
            Step::Retry(ns) => {
                sumi_rt::supervise::sleep(ns);
                continue;
            }
            Step::ReadOnly if !fallback => {
                let _ = debug_format(log, format_args!("blk0: {why}; opening it read-only"));
                fallback = true;
                tries = 0;
                continue;
            }
            // A read-only open never refuses writers; if one did, report it, never loop.
            Step::ReadOnly => classify(no),
            Step::Give(report) => report,
        };
        match report {
            StorageReport::NoPool(_) => {
                let _ = debug_format(log, format_args!("no Kura pool on blk0 ({why}); {until}"));
            }
            StorageReport::Stopped(cause) => {
                let _ = debug_format(
                    log,
                    format_args!(
                        "blk0: {why}; storage stopped ({}, {tries} of {OPEN_TRIES} tries); \
                         {until}",
                        cause.word()
                    ),
                );
            }
            // Not given by `classify`.
            StorageReport::Pending | StorageReport::Mounted(_) => {}
        }
        return Err(report);
    }
}

/// Rescue mode's pool (6J-4b; `rescue.rs`): `/dev/blk0` opened without `WRITE`, its Kura
/// partition's pool opened read-only with no guard replay, purge resume or repair, with the
/// normal start's bounded retries, `rescue: pool on blk0 at commit {n}, read-only`; else the
/// report, its cause logged once.
pub fn mount_rescue(log: Handle) -> Result<Served<RescuePoolDisk>, StorageReport> {
    // Already read-only: the fallback argument changes nothing.
    let (pool, view) = open_with_retries(log, NOTHING_TO_BROWSE, |_| {
        let channel = open_blk0(BLK_WAIT_NS, RESCUE_BLK_FLAGS)
            .map_err(|s| (NoPool::Device(s), format!("/dev/blk0: {}", StatusName(s))))?;
        let disk = BlkDisk::open(channel).map_err(|why| (NoPool::Disk, why))?;
        // A byte comparison cannot detect a refused write or an empty
        // flush. Sample the shared guard after *each* admission attempt,
        // including failures that the retry loop might otherwise hide.
        // This measurement ends at mount. It says nothing about later jobs.
        let opened = open_read_only(disk);
        let denied = match &opened {
            Ok((_, view)) => view.clone().into_inner().denied(),
            Err(reason) => reason.denied,
        };
        let line = if denied == 0 {
            "rescue admission: no source writes or flushes attempted"
        } else {
            "rescue admission: source write or flush refused"
        };
        let _ = debug_write(log, line);
        opened.map_err(|r| (r.why, r.words))
    })?;
    let n = pool.last_commit();
    let _ = debug_format(
        log,
        format_args!("rescue: pool on blk0 at commit {n}, read-only"),
    );
    Ok(Served::new(pool, view, random_id))
}

/// Acquire a *new* disk connection after teardown. The driver requires
/// every client and all in-flight I/O to drain for WRITE. Only retry
/// opening the node. Never repeat an action after acquiring the writer.
pub(crate) fn action_disk(write: bool) -> Option<(BlkDisk<Channel>, u64)> {
    let flags = if write {
        NORMAL_BLK_FLAGS
    } else {
        RESCUE_BLK_FLAGS
    };
    let channel = open_blk0(BLK_WAIT_NS, flags).ok()?;
    let disk = BlkDisk::open(channel).ok()?;
    let generation = disk.generation();
    Some((disk, generation))
}

/// The pool on `/dev/blk0`'s Kura partition, in `mode`; else why not, with words for the
/// log (`decide::classify` decides what that means).
fn open_disk_pool(mode: Mode) -> Result<Pool<PoolDisk>, (NoPool, String)> {
    let channel = open_blk0(BLK_WAIT_NS, NORMAL_BLK_FLAGS)
        .map_err(|s| (NoPool::Device(s), format!("/dev/blk0: {}", StatusName(s))))?;
    let mut disk = BlkDisk::open(channel).map_err(|why| (NoPool::Disk, why))?;
    let mode = disk.mount_mode(mode);
    let (start, len) = match gpt::find(&mut disk, &KURA_POOL_TYPE) {
        Ok(Some(found)) => found,
        Ok(None) => return Err((NoPool::NoPartition, "no Kura partition".into())),
        Err(GptError::NoGpt) => {
            return Err((NoPool::Gpt(GptError::NoGpt), "no partition table".into()));
        }
        Err(e) => return Err((NoPool::Gpt(e), format!("partition table: {e:?}"))),
    };
    let mut part = Partition::new(disk, start, len)
        .map_err(|e| (NoPool::Partition, format!("Kura partition: {e:?}")))?;
    // KuraFS 6L-2b (owner ruling 2026-12-19): a pool whose installation record names no
    // default system is not served. Its record is read before anything is written, so such a
    // pool is stopped untouched: no guard replay, no record repair, no open.
    if let Some(no) = before_open(sumi_kurafs::read_install_record(&mut part)) {
        return Err((no, format!("pool: {}", sumi_kurafs::SystemError::NoDefault)));
    }
    // The two purge guards of a pool that fills its partition (as every pool is made): a
    // damaged block there is a guard that is not clear (`decide::opened`).
    let guards = fence_blocks(part.size() / BLOCK as u64);
    // A malformed maintenance sector must keep the original open error
    // and its address. Never continue a failed recovery via a normal open.
    // A read-only mount writes nothing: it resumes no recovery, and a
    // pool that needs one refuses its open.
    let replay = if mode == Mode::ReadWrite {
        match sumi_kurafs::purge::resume(&mut part) {
            Ok(_) => Replay::Ran,
            Err(e) => {
                let why = Pool::open(&mut part, Mode::ReadOnly).err();
                if let Some(why) = why {
                    let no = opened(why, guards, Replay::Refused(e));
                    return Err((no, format!("pool: {why:?}")));
                }
                return Err((
                    NoPool::Replay(e),
                    format!("pool: maintenance recovery refused: {e:?}"),
                ));
            }
        }
    } else {
        Replay::NotRun
    };
    Pool::open(PoolDisk::new(part), mode)
        .map_err(|e| (opened(e, guards, replay), format!("pool: {e:?}")))
}

/// Every missing home made (crate docs, item 2), with the skeleton it was made from: how many
/// it made, or exit 5 when that left the pool failed.
pub fn homes(fs: &mut Fs<PoolDisk>, log: Handle) -> Result<(Vec<SkelEntry>, usize), ExitCode> {
    let skel = skel_files();
    let passwd = fs
        .reconcile_homes(now())
        .map(|r| r.unwrap_or_else(|| etc_text(fs, "passwd")));
    let made = match passwd.and_then(|passwd| fs.homes_from(&passwd, &skel, now())) {
        Ok((_, made)) => {
            // Quiet when every home is there: a line only for a start that made some.
            if made > 0 {
                let _ = debug_format(log, format_args!("homes made: {made}"));
            }
            made
        }
        Err(s) if fs.pool().is_failed() => {
            let _ = debug_format(log, format_args!("homes: {}; pool failed", StatusName(s)));
            return Err(ExitCode::from(5));
        }
        Err(s) => {
            let _ = debug_format(log, format_args!("passwd: {}; no homes", StatusName(s)));
            0
        }
    };
    Ok((skel, made))
}

/// The missing certificate folders made (crate docs, item 2): whether that changed the pool, or
/// may have; or exit 5 when it left the pool failed. Any other failure is logged and the start
/// goes on: without the folders programs refuse every secure connection, and nothing else.
pub fn certificate_folders(fs: &mut Fs<PoolDisk>, log: Handle) -> Result<bool, ExitCode> {
    let why = match fs.certificate_folders(now()) {
        Ok(made) => return Ok(made > 0),
        Err(s) => StatusName(s),
    };
    if fs.pool().is_failed() {
        let _ = debug_format(log, format_args!("certificate folders: {why}; pool failed"));
        return Err(ExitCode::from(5));
    }
    let _ = debug_format(log, format_args!("certificate folders: {why}"));
    // Those made before the one that failed stay.
    Ok(true)
}

/// The account file `name` of the `etc` volume (`accountd`'s public copy), empty if it is not
/// there. Never `/boot`'s: no boot module holds account files (KuraFS 6M-2, invariant K-R6).
fn etc_text(fs: &mut Fs<PoolDisk>, name: &str) -> String {
    pool_file(fs, "etc", &[name])
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

/// Who gets Damage alerts, read once at start (K-I4, `admins.rs`); why nobody does, or which
/// of the policy's names match nobody, is logged.
pub fn admins(fs: &mut Fs<PoolDisk>, log: Handle) -> Admins {
    let text = std::fs::read_to_string(POLICY).map_err(|e| e.to_string());
    let passwd = etc_text(fs, "passwd");
    let group = etc_text(fs, "group");
    let (admins, lines) = Admins::load(text.as_deref().map_err(Clone::clone), &passwd, &group);
    for line in lines {
        let _ = debug_format(log, format_args!("pool alerts: {POLICY}: {line}"));
    }
    admins
}

/// The file at `path` below the root of volume `vol` of `fs`'s pool, if it is there (at
/// most [`FILE_MAX`] bytes of it).
pub fn pool_file(fs: &mut Fs<PoolDisk>, vol: &str, path: &[&str]) -> Option<Vec<u8>> {
    let pool = fs.pool_mut();
    let vol = pool.volume(vol).ok()??;
    let mut obj = ROOT_OBJ;
    for name in path {
        obj = pool.lookup(vol, obj, name.as_bytes()).ok()??;
    }
    let size = pool.stat(vol, obj).ok()?.size.min(FILE_MAX);
    let mut buf = vec![0u8; usize::try_from(size).ok()?];
    let n = pool.read(vol, obj, 0, &mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

/// Makes the test argument's marker file (ruling R62) in `var`, root's.
pub fn make_marker(fs: &mut Fs<PoolDisk>, now: u64) -> Result<(), String> {
    let pool = fs.pool_mut();
    let vol = pool
        .volume("var")
        .ok()
        .flatten()
        .ok_or_else(|| "no volume var".to_string())?;
    let mut at = ROOT_OBJ;
    for (i, name) in TEST_MARKER.iter().enumerate() {
        let kind = if i + 1 == TEST_MARKER.len() {
            ObjKind::File
        } else {
            ObjKind::Dir
        };
        let mode = if kind == ObjKind::File { 0o644 } else { 0o755 };
        at = match pool.lookup(vol, at, name.as_bytes()) {
            Ok(Some(obj)) => obj,
            Ok(None) => pool
                .create(
                    vol,
                    at,
                    name.as_bytes(),
                    kind,
                    Owner {
                        mode,
                        ..SYSTEM_OWNER
                    },
                    now,
                )
                .map_err(|e| format!("{name}: {e:?}"))?,
            Err(e) => return Err(format!("{name}: {e:?}")),
        };
    }
    Ok(())
}

/// The start files of a new home, read once.
fn skel_files() -> Vec<SkelEntry> {
    let mut out = Vec::new();
    for &rel in SKEL_FILES {
        let path = format!("{SKEL}/{rel}");
        let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= FILE_MAX);
        if small && let Ok(data) = std::fs::read(&path) {
            out.push(SkelEntry {
                path: rel.to_string(),
                dir: false,
                data,
            });
        }
    }
    out
}
