//! The Kura boot's test program (phase 10 stage 2, Tasks C1 and C2): the Kura Filesystem library
//! on Sumi, over two boots on one disk. It reads the clock (`/dev/rtc0`), then opens the pool on
//! the disk xtask made: the partition the disk's GPT names as Kura's, read through `/dev/blk0`
//! ([`BlkDisk`]), read-write, and logs `pool opened at commit <n>`. Then:
//! - with no volume `kuratest` (the first boot, [`first_boot`]): it makes the volume, `data`
//!   and `note`, commits (`wrote commit <n>`), makes `uncommitted` without committing
//!   (`uncommitted change made`) and waits for ever, never exiting, while xtask kills QEMU: the
//!   cut;
//! - with it (the second boot, [`second_boot`]): it reads `data` and `note` back, finds
//!   `uncommitted` gone, runs the check, appends to `note`, commits (`read back passed, commit
//!   <n>`) and exits 0.
//!
//! On any failure it logs `FAILED: <what>` and exits 1.
//!
//! Bootstrap: `debug_log`, `ns`.
//!
//! Exit codes: 0 the second boot read everything back; 1 a step failed; 2 a bootstrap handle is
//! missing. The first boot does not exit.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::convert::Infallible;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_kurafs::gpt::{self, KURA_POOL_TYPE};
use sumi_kurafs::{
    Disk, DiskError, Mode, ObjId, ObjKind, Owner, Partition, Pool, ROOT_OBJ, SECTOR, VolId,
    VolumeKind,
};
use sumi_proto::block::{self, AttachVmo, Attached, Flush, GetInfo, Info, Io};
use sumi_proto::dir;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::rtc::{GetTime, Time};
use sumi_proto::{BAD_PATH, BUSY, OK, Status};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, SIG_SIGNALED, bootstrap, call, clock_get, deadline_after, debug_format, debug_write,
    handle_close, handle_duplicate, ns, random_get, rights, timer_create, timer_set, vmo_create,
    vmo_read, vmo_write, wait_one,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long any one answer may take (TCG is slow, and the Mac may be busy).
const ANSWER_NS: u64 = 20 * SECOND;
/// How long a device may take to appear: this program starts at boot, beside `devd`, which
/// starts the drivers.
const DEVICE_NS: u64 = 60 * SECOND;
/// The memory object the disk reads into and writes from, attached once.
const BLK_VMO_BYTES: usize = 1 << 20;
/// The most one request moves: [`block::MAX_SECTORS_PER_IO`] sectors (64 KiB).
const IO_BYTES: usize = block::MAX_SECTORS_PER_IO as usize * SECTOR;

/// This program's namespace view (its `ns` handle), set once by `main`.
static VIEW: AtomicU64 = AtomicU64::new(0);

fn view() -> Handle {
    Handle(VIEW.load(Ordering::Relaxed))
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Sleeps `ns` (bounded: at most a second more if the timer misbehaves).
fn sleep(ns: u64) {
    if let Ok(t) = timer_create() {
        if timer_set(t, deadline_after(ns)).is_ok() {
            let _ = wait_one(t, SIG_SIGNALED, deadline_after(ns + SECOND));
        }
        close(&[t]);
    }
}

/// A status, by name, for a reason.
fn st(status: Status) -> String {
    StatusName(status).to_string()
}

/// `/dev/blk0` as a [`Disk`]: one memory object of [`BLK_VMO_BYTES`] attached once; each read
/// or write is checked (aligned, in range) before any request, and moved through the object in
/// requests of at most [`IO_BYTES`]. Any error of the protocol is [`DiskError::Io`].
struct BlkDisk {
    conn: Handle,
    vmo: Handle,
    /// The attached object's id.
    id: u32,
    /// The disk's size in sectors of [`SECTOR`] bytes (`Info.sectors`; its size in bytes does
    /// not overflow, checked by [`open_disk`]).
    sectors: u64,
}

impl BlkDisk {
    /// Checks a range of `len` bytes at `off`: aligned first, then in range. Its first sector.
    fn check(&self, off: u64, len: usize) -> Result<u64, DiskError> {
        let sector = SECTOR as u64;
        let len = u64::try_from(len).map_err(|_| DiskError::OutOfRange)?;
        if !off.is_multiple_of(sector) || !len.is_multiple_of(sector) {
            return Err(DiskError::Unaligned);
        }
        match off.checked_add(len) {
            Some(end) if end <= self.size() => Ok(off / sector),
            _ => Err(DiskError::OutOfRange),
        }
    }

    /// The requests of `ordinal` ([`block::READ`] or [`block::WRITE`]) for `len` bytes (a
    /// multiple of [`SECTOR`], at most [`BLK_VMO_BYTES`]) from sector `first`, between the disk
    /// and the object from its start: at most [`IO_BYTES`] each, one after another.
    fn io(&self, ordinal: u32, first: u64, len: usize) -> Result<(), DiskError> {
        let mut done = 0usize;
        while done < len {
            let n = (len - done).min(IO_BYTES);
            let sector = first
                .checked_add((done / SECTOR) as u64)
                .ok_or(DiskError::OutOfRange)?;
            let count = u32::try_from(n / SECTOR).map_err(|_| DiskError::Io)?;
            let io = Io {
                id: self.id,
                offset: done as u64,
                sector,
                count,
            };
            let mut request = [0u8; 64];
            let size = io
                .encode(ordinal, &mut request)
                .map_err(|_| DiskError::Io)?;
            let status = blk_status(self.conn, request.get_mut(..size).ok_or(DiskError::Io)?)
                .map_err(|_| DiskError::Io)?;
            if status != OK {
                return Err(DiskError::Io);
            }
            done += n;
        }
        Ok(())
    }
}

impl Disk for BlkDisk {
    fn size(&self) -> u64 {
        self.sectors.saturating_mul(SECTOR as u64)
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let mut sector = self.check(off, buf.len())?;
        for window in buf.chunks_mut(BLK_VMO_BYTES) {
            self.io(block::READ, sector, window.len())?;
            vmo_read(self.vmo, 0, window).map_err(|_| DiskError::Io)?;
            sector = sector
                .checked_add((window.len() / SECTOR) as u64)
                .ok_or(DiskError::OutOfRange)?;
        }
        Ok(())
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        let mut sector = self.check(off, buf.len())?;
        for window in buf.chunks(BLK_VMO_BYTES) {
            vmo_write(self.vmo, 0, window).map_err(|_| DiskError::Io)?;
            self.io(block::WRITE, sector, window.len())?;
            sector = sector
                .checked_add((window.len() / SECTOR) as u64)
                .ok_or(DiskError::OutOfRange)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        let mut request = [0u8; HEADER_LEN];
        let n = Flush.encode(&mut request).map_err(|_| DiskError::Io)?;
        let status = blk_status(self.conn, request.get_mut(..n).ok_or(DiskError::Io)?)
            .map_err(|_| DiskError::Io)?;
        if status == OK {
            Ok(())
        } else {
            Err(DiskError::Io)
        }
    }
}

impl Drop for BlkDisk {
    fn drop(&mut self) {
        close(&[self.conn, self.vmo]);
    }
}

/// `call` of `request` (no handles) on the disk connection `conn`: the reply's status.
fn blk_status(conn: Handle, request: &mut [u8]) -> Result<Status, String> {
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        request,
        &[],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("block request: {e:?}"))?;
    Header::decode(reply.get(..info.bytes as usize).unwrap_or(&reply))
        .map(|h| h.status)
        .map_err(|s| format!("block reply: {}", st(s)))
}

/// Attaches (a duplicate of) `vmo` on the disk connection `conn`: its id.
fn attach(conn: Handle, vmo: Handle) -> Result<u32, String> {
    let dup = handle_duplicate(vmo, rights::READ | rights::WRITE | rights::TRANSFER)
        .map_err(|e| format!("duplicate: {e:?}"))?;
    let mut request = [0u8; HEADER_LEN];
    let n = match AttachVmo.encode(&mut request) {
        Ok(n) => n,
        Err(s) => {
            close(&[dup]);
            return Err(format!("encode AttachVmo: {}", st(s)));
        }
    };
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        &mut request[..n],
        &[dup],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    );
    let info = match info {
        Ok(i) => i,
        Err(e) => {
            // Not sent: the duplicate is still ours.
            close(&[dup]);
            return Err(format!("AttachVmo: {e:?}"));
        }
    };
    let reply = reply.get(..info.bytes as usize).unwrap_or(&reply);
    match Attached::decode(reply) {
        Ok(a) => Ok(a.id),
        Err(_) => Err(format!(
            "AttachVmo: {}",
            st(Header::decode(reply).map_or(BAD_PATH, |h| h.status))
        )),
    }
}

/// The disk's geometry (`GetInfo` on `conn`).
fn get_info(conn: Handle) -> Result<Info, String> {
    let mut request = [0u8; HEADER_LEN];
    let n = GetInfo
        .encode(&mut request)
        .map_err(|s| format!("encode GetInfo: {}", st(s)))?;
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("GetInfo: {e:?}"))?;
    Info::decode(reply.get(..info.bytes as usize).unwrap_or(&reply))
        .map_err(|s| format!("GetInfo reply: {}", st(s)))
}

/// Opens `/dev/blk0` (while it is not there yet, or `BUSY` because the driver has not yet
/// seen a connection closed before, until [`DEVICE_NS`] from now), reads its geometry and
/// attaches a new object of [`BLK_VMO_BYTES`].
fn open_disk() -> Result<BlkDisk, String> {
    let end = deadline_after(DEVICE_NS);
    let conn = loop {
        match ns::open_wait(view(), "/dev/blk0", dir::WRITE, end) {
            Ok((conn, _)) => break conn,
            Err(BUSY) if clock_get() < end => sleep(10 * MS),
            Err(s) => return Err(format!("open /dev/blk0: {}", st(s))),
        }
    };
    let opened = (|| {
        let info = get_info(conn)?;
        if info.sector_size != SECTOR as u32 {
            return Err("sector size".to_string());
        }
        if info.sectors.checked_mul(SECTOR as u64).is_none() {
            return Err(format!("disk size: {} sectors", info.sectors));
        }
        let vmo = vmo_create(BLK_VMO_BYTES as u64).map_err(|e| format!("vmo: {e:?}"))?;
        match attach(conn, vmo) {
            Ok(id) => Ok((vmo, id, info.sectors)),
            Err(e) => {
                close(&[vmo]);
                Err(e)
            }
        }
    })();
    match opened {
        Ok((vmo, id, sectors)) => Ok(BlkDisk {
            conn,
            vmo,
            id,
            sectors,
        }),
        Err(e) => {
            close(&[conn]);
            Err(e)
        }
    }
}

/// Opens the pool on the partition the disk's GPT names as Kura's, read-write.
fn open_pool() -> Result<Pool<Partition<BlkDisk>>, String> {
    let mut disk = open_disk()?;
    let (start, len) = match gpt::find(&mut disk, &KURA_POOL_TYPE) {
        Ok(Some(found)) => found,
        Ok(None) => return Err("no Kura partition".to_string()),
        Err(e) => return Err(format!("partition table: {e:?}")),
    };
    let part = Partition::new(disk, start, len).map_err(|e| format!("Kura partition: {e:?}"))?;
    Pool::open(part, Mode::ReadWrite).map_err(|e| format!("open the pool: {e:?}"))
}

/// One `GetTime` on the clock connection `conn`.
fn get_time(conn: Handle) -> Result<Time, String> {
    let mut request = [0u8; HEADER_LEN];
    let n = GetTime
        .encode(&mut request)
        .map_err(|s| format!("encode GetTime: {}", st(s)))?;
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("GetTime: {e:?}"))?;
    Time::decode(reply.get(..info.bytes as usize).unwrap_or(&reply))
        .map_err(|s| format!("GetTime reply: {}", st(s)))
}

/// Now, from `/dev/rtc0`, in nanoseconds since the Unix epoch: `unix_seconds × 1_000_000_000
/// + nanos`. A time before the epoch, or one past what 64 bits hold, is `clock`.
fn rtc_now_ns() -> Result<u64, String> {
    let (conn, _) = ns::open_wait(view(), "/dev/rtc0", 0, deadline_after(DEVICE_NS))
        .map_err(|s| format!("clock: open /dev/rtc0: {}", st(s)))?;
    let time = get_time(conn).map_err(|e| format!("clock: {e}"));
    close(&[conn]);
    let time = time?;
    u64::try_from(time.unix_seconds)
        .ok()
        .and_then(|s| s.checked_mul(SECOND))
        .and_then(|ns| ns.checked_add(u64::from(time.nanos)))
        .ok_or_else(|| "clock".to_string())
}

/// Its volume (plan "Fixed names and numbers").
const VOLUME: &str = "kuratest";
/// The length of its file `data`.
const DATA_LEN: u64 = 200_000;
/// Its file `note` after the first boot's commit.
const NOTE_1: &str = "written on Sumi, boot 1\n";
/// What the second boot appends to `note`.
const NOTE_2: &str = "read back on Sumi, boot 2\n";
/// The length of the file `uncommitted` (bytes of [`UNCOMMITTED_BYTE`]), never committed.
const UNCOMMITTED_LEN: usize = 4096;
const UNCOMMITTED_BYTE: u8 = 0xAB;
/// The most of `note` read back (it is far shorter; a longer one differs anyway).
const NOTE_MAX: u64 = 4096;
/// The volume's root directory's owner.
const ROOT_OWNER: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o755,
};
/// Each file's owner.
const FILE_OWNER: Owner = Owner {
    uid: 0,
    gid: 0,
    mode: 0o644,
};

/// Byte `i` of the file `data`.
fn pattern(i: u64) -> u8 {
    (i.wrapping_mul(31) ^ (i >> 12)) as u8
}

type KuraPool = Pool<Partition<BlkDisk>>;

/// Makes file `name` in `vol`'s root directory and writes `bytes` into it at 0, at `now`.
fn create_file(
    pool: &mut KuraPool,
    vol: VolId,
    name: &str,
    bytes: &[u8],
    now: u64,
) -> Result<ObjId, String> {
    let obj = pool
        .create(
            vol,
            ROOT_OBJ,
            name.as_bytes(),
            ObjKind::File,
            FILE_OWNER,
            now,
        )
        .map_err(|e| format!("create {name}: {e:?}"))?;
    let n = pool
        .write(vol, obj, 0, bytes, now)
        .map_err(|e| format!("write {name}: {e:?}"))?;
    if n != bytes.len() {
        return Err(format!("write {name}: {n} of {} bytes", bytes.len()));
    }
    Ok(obj)
}

/// The first boot (no volume yet): makes the volume, `data` and `note`, commits and logs
/// `wrote commit <n>`; then makes `uncommitted` without committing, logs `uncommitted change
/// made`, and waits for ever. It never commits again and never exits, so after the commit
/// nothing can reach the disk but what that change writes (the library keeps it in memory
/// until a commit: data.rs "Dirty data"), and QEMU is killed on that line: the cut. Returns
/// only on a failure.
fn first_boot(pool: &mut KuraPool, log: Handle) -> Result<Infallible, String> {
    let now = rtc_now_ns()?;
    let mut uuid = [0u8; 16];
    random_get(&mut uuid).map_err(|e| format!("random: {e:?}"))?;
    let vol = pool
        .create_volume(VOLUME, uuid, VolumeKind::File, ROOT_OWNER, now)
        .map_err(|e| format!("create volume {VOLUME}: {e:?}"))?;
    let data: Vec<u8> = (0..DATA_LEN).map(pattern).collect();
    create_file(pool, vol, "data", &data, now)?;
    create_file(pool, vol, "note", NOTE_1.as_bytes(), now)?;
    let n = pool
        .commit(rtc_now_ns()?)
        .map_err(|e| format!("commit: {e:?}"))?;
    let _ = debug_format(log, format_args!("wrote commit {n}"));
    let now = rtc_now_ns()?;
    create_file(
        pool,
        vol,
        "uncommitted",
        &[UNCOMMITTED_BYTE; UNCOMMITTED_LEN],
        now,
    )?;
    let _ = debug_format(log, format_args!("uncommitted change made"));
    loop {
        sleep(3600 * SECOND);
    }
}

/// File `name` in `vol`'s root directory (`no file <name>` when there is none).
fn find(pool: &mut KuraPool, vol: VolId, name: &str) -> Result<ObjId, String> {
    pool.lookup(vol, ROOT_OBJ, name.as_bytes())
        .map_err(|e| format!("lookup {name}: {e:?}"))?
        .ok_or_else(|| format!("no file {name}"))
}

/// The second boot (the volume is there): reads `data` and `note` back, finds `uncommitted`
/// gone, runs the check, appends [`NOTE_2`] to `note` and commits: the commit's number.
fn second_boot(pool: &mut KuraPool, vol: VolId) -> Result<u64, String> {
    let data = find(pool, vol, "data")?;
    let size = pool
        .stat(vol, data)
        .map_err(|e| format!("stat data: {e:?}"))?
        .size;
    let want = usize::try_from(DATA_LEN).map_err(|_| "data length".to_string())?;
    let mut got = vec![0u8; want];
    let n = pool
        .read(vol, data, 0, &mut got)
        .map_err(|e| format!("read data: {e:?}"))?;
    let differs = got
        .get(..n)
        .unwrap_or(&[])
        .iter()
        .enumerate()
        .find(|&(i, &b)| b != pattern(i as u64))
        .map(|(i, _)| i as u64);
    // A shorter file differs where it ends, a longer one where `data` should.
    if let Some(at) = differs.or_else(|| (size != DATA_LEN).then(|| size.min(DATA_LEN))) {
        return Err(format!("data differs at {at}"));
    }
    let note = find(pool, vol, "note")?;
    let size = pool
        .stat(vol, note)
        .map_err(|e| format!("stat note: {e:?}"))?
        .size;
    let mut text = vec![0u8; usize::try_from(size.min(NOTE_MAX)).unwrap_or(0)];
    let n = pool
        .read(vol, note, 0, &mut text)
        .map_err(|e| format!("read note: {e:?}"))?;
    text.truncate(n);
    if text != NOTE_1.as_bytes() {
        return Err(format!("note is {:?}", String::from_utf8_lossy(&text)));
    }
    if pool
        .lookup(vol, ROOT_OBJ, b"uncommitted")
        .map_err(|e| format!("lookup uncommitted: {e:?}"))?
        .is_some()
    {
        return Err("uncommitted change survived".to_string());
    }
    match pool.check() {
        Ok(report) if report.is_clean() => {}
        Ok(report) => return Err(format!("check: {report:?}")),
        Err(e) => return Err(format!("check: {e:?}")),
    }
    let now = rtc_now_ns()?;
    let n = pool
        .write(vol, note, NOTE_1.len() as u64, NOTE_2.as_bytes(), now)
        .map_err(|e| format!("write note: {e:?}"))?;
    if n != NOTE_2.len() {
        return Err(format!("write note: {n} of {} bytes", NOTE_2.len()));
    }
    pool.commit(rtc_now_ns()?)
        .map_err(|e| format!("commit: {e:?}"))
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_write(log, "FAILED: missing ns");
        return 2;
    };
    VIEW.store(view.0, Ordering::Relaxed);
    let opened = (|| {
        // The clock first: read once here so that a clock this program cannot use fails
        // before the pool is opened.
        rtc_now_ns()?;
        open_pool()
    })();
    let mut pool = match opened {
        Ok(pool) => pool,
        Err(what) => {
            let _ = debug_format(log, format_args!("FAILED: {what}"));
            return 1;
        }
    };
    let _ = debug_format(
        log,
        format_args!("pool opened at commit {}", pool.last_commit()),
    );
    let ran = match pool.volume(VOLUME) {
        Ok(None) => match first_boot(&mut pool, log) {
            Ok(never) => match never {},
            Err(what) => Err(what),
        },
        Ok(Some(vol)) => second_boot(&mut pool, vol),
        Err(e) => Err(format!("volume {VOLUME}: {e:?}")),
    };
    match ran {
        Ok(n) => {
            let _ = debug_format(log, format_args!("read back passed, commit {n}"));
            0
        }
        Err(what) => {
            let _ = debug_format(log, format_args!("FAILED: {what}"));
            1
        }
    }
}
