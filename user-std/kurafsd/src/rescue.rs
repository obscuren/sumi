//! Rescue mode (6J-4b; recovery spec "Entry and trust", "Admission before root selection" and
//! "Host and guest ordering"), host-compiled: `kurafsd rescue` opens the pool read-only and
//! never writes, so the rescue console can look at a disk without changing it.
//!
//! - **The device.** `/dev/blk0` is opened without `WRITE` (`mount::mount_rescue`, with
//!   `blk::RESCUE_BLK_FLAGS`), so the driver refuses every write itself (`sumi-blk`:
//!   `ACCESS_DENIED` for a client not opened with it). Below the engine every write and flush
//!   is refused again by [`ReadOnlyDisk`] (`Io`), which wraps the device before its partition
//!   table is read and counts what it refused, an open that failed included
//!   ([`Refused::denied`]).
//! - **The pool** ([`open_read_only`]). The partition table and the Kura partition as a normal
//!   start reads them, then `Pool::open` in `Mode::ReadOnly`: no purge guard replay
//!   (`purge::resume` is never called), no purge resume, no repair, no maintenance and no
//!   commit. A pool whose guard is not clear does not open (the engine refuses it read-only),
//!   which is `Stopped(ActiveGuard)` (`decide::opened` with `Replay::NotRun`): nothing is
//!   served. Every other failure is classified as a normal start's (`decide::classify`), and
//!   an uncertain disk (unreadable, a damaged table, no label, an unsupported pool) is read no
//!   further.
//! - **The view** ([`Served`]). Only the tree's nodes (`sys`, `bin`, `usr`, `applications`,
//!   `home`, `etc`, `var`) and the storage node are published ([`rescue_node`]); `sys` and
//!   `bin` are the volume named `sys`, unchanged by 6L-2b (no system is served in rescue); there is no
//!   homes node and no control node, and a storage connection opens no service, limited or
//!   desktop volume (`ACCESS_DENIED`), so there are no per-user mounts. Every connection is
//!   confined read-only (`dir::Access::ReadOnly`): an open asking a write flag and every
//!   request but `READ_DIR`, `STAT` and `READ` (and `CONFINE` to read-only) answer
//!   `ACCESS_DENIED`; the server refuses write flags first ([`OPEN_FLAGS`]). Reads are F1's
//!   as in a normal start (the identity each connection was opened with).
//! - **The status.** On a storage connection `StartupState` answers the storage class and
//!   `kura::rescue::GetStatus` the [`RescueStatus`]: the class, the pool's UUID and commit,
//!   and that it is mounted read-only. A mounted pool's class is its health from its
//!   recorded evidence (`Fs::recorded_state`), not `ReadOnly` for the mount, so the rescue
//!   model gives it the access of its health (`sumi_rescue::Access`).
//! - **The menu's requests** (6J-7, invariant K-R5). On a tree connection, before the
//!   read-only confinement looks at it, two read-only requests are answered with no approval
//!   (rescue has no `privd`): `kura::MANAGE` (`Fs::inspect_read_only`: the public state,
//!   `Health`, and only with `sumi_rescue::ADMIN_READS`, off pending the owner, the
//!   administrator's report and a check; every other operation and any writable mount refused)
//!   and, only with the same switch, `kura::rescue::RewindAsk` (`rewind_view`, the engine's
//!   read-only rewind preview on a second handle to the same read-only disk; `ACCESS_DENIED`
//!   without it). Neither writes: the pool is read-only and the disk below it refuses every
//!   write ([`ReadOnlyDisk`]).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sumi_abi::Stamp;

use sumi_kurafs::format::history::fence_blocks;
use sumi_kurafs::gpt::{self, GptError, KURA_POOL_TYPE};
use sumi_kurafs::{BLOCK, Disk, DiskError, Mode, Partition, Pool};
use sumi_kurafs_serve::export::{FileRef, SourceId, View, select_public};
use sumi_kurafs_serve::{Checks, Fs, Node};
use sumi_proto::dir::{self, Entry, ReadDir, ReadDirReply};
use sumi_proto::file::{self, READ_MAX, Read, ReadReply, Stat, StatReply};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::kura::rescue::{
    self, ExportAnswer, ExportAsk, ExportRefusal, GetStatus, Mount, RescueStatus, RewindAsk,
};
use sumi_proto::kura::{self as kura_wire, Request as KuraRequest};
use sumi_proto::storage::{
    OPEN_DESKTOP, OPEN_LIMITED, OPEN_STORAGE, REPORT_LEN, STARTUP_STATE, StorageReport,
};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, Status, UNSUPPORTED, from_error, kind};
use sumi_ramfs::{Who, heap_room, needs_heap_room};

use crate::decide::{NoPool, Replay, opened};
use crate::export::Export;
use crate::export::wire::{PlanAsk, private_folder, refused};
use crate::open::{At, Conn, OpenArgs, STORAGE_NODE, TREE_NODES};
use crate::report::{mounted, startup_state};

/// The open flags the rescue handler honours: no write flag (`dir::WRITE_FLAGS`), so the
/// server refuses an open that asks one with `ACCESS_DENIED` before the handler sees it.
pub const OPEN_FLAGS: u32 = dir::NODE | dir::DIRECTORY;

/// What rescue answers every change with: the kernel's `AccessDenied`, as a read-only
/// confinement and a read-only pool do.
pub fn denied() -> Status {
    from_error(sumi_abi::Error::AccessDenied)
}

/// A disk that only reads: every write and flush is refused (`Io`) and counted, never passed
/// on (module docs). The second boundary below the read-only mount, as the engine's
/// offline inspection keeps one (`sumi_kurafs::health`). The count is shared with whoever
/// holds [`ReadOnlyDisk::counter`], so it outlives a disk an open that failed dropped.
/// A clone is a second handle to the same device and count, refusing writes alike (6J-7: the
/// rewind view and a check's scan read through one), one read at a time.
pub struct ReadOnlyDisk<D> {
    inner: Arc<Mutex<D>>,
    bytes: u64,
    denied: Arc<AtomicU64>,
}

impl<D> Clone for ReadOnlyDisk<D> {
    fn clone(&self) -> Self {
        ReadOnlyDisk {
            inner: self.inner.clone(),
            bytes: self.bytes,
            denied: self.denied.clone(),
        }
    }
}

impl<D: Disk> ReadOnlyDisk<D> {
    pub fn new(inner: D) -> Self {
        ReadOnlyDisk {
            bytes: inner.size(),
            inner: Arc::new(Mutex::new(inner)),
            denied: Arc::new(AtomicU64::new(0)),
        }
    }

    /// How many writes and flushes were refused (the tests read it: a rescue mount's engine
    /// never even tries).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn denied(&self) -> u64 {
        self.denied.load(Ordering::Relaxed)
    }

    /// The shared count of refused writes and flushes ([`ReadOnlyDisk::denied`]'s).
    fn counter(&self) -> Arc<AtomicU64> {
        self.denied.clone()
    }

    fn refuse(&mut self) -> Result<(), DiskError> {
        // 2^64 refusals cannot happen: the count never wraps back to zero.
        self.denied.fetch_add(1, Ordering::Relaxed);
        Err(DiskError::Io)
    }
}

impl<D: Disk> Disk for ReadOnlyDisk<D> {
    fn size(&self) -> u64 {
        self.bytes
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.inner
            .lock()
            .map_err(|_| DiskError::Gone)?
            .read(off, buf)
    }

    fn write(&mut self, _: u64, _: &[u8]) -> Result<(), DiskError> {
        self.refuse()
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.refuse()
    }
}

/// The disk a rescue pool is on: the Kura partition of the read-only device.
pub type RescueDisk<D> = Partition<ReadOnlyDisk<D>>;

/// Why a rescue open gave no pool ([`open_read_only`]).
#[derive(Debug)]
pub struct Refused {
    /// What it means (`decide::classify` decides).
    pub why: NoPool,
    /// Words for the log.
    pub words: String,
    /// How many writes and flushes the read-only disk refused on the way, the failed open's
    /// included (the tests read it: none, so no guard replay or purge resume was even tried).
    #[cfg_attr(not(test), allow(dead_code))]
    pub denied: u64,
}

/// The pool on `disk`'s Kura partition, opened read-only with nothing replayed (module docs),
/// and a second handle to that partition (the same read-only disk) for the rewind view; else
/// why not ([`Refused`]).
pub fn open_read_only<D: Disk>(disk: D) -> Result<(Pool<RescueDisk<D>>, RescueDisk<D>), Refused> {
    let (part, denied) = rescue_partition(disk)?;
    let view = part.clone();
    Ok((rescue_pool(part, &denied)?, view))
}

/// The count of refused writes and flushes, as a [`Refused`] reports it.
type Denied = Arc<AtomicU64>;

/// A refusal for `why`, with `denied`'s count so far.
fn refusal(denied: &Denied, why: NoPool, words: String) -> Refused {
    Refused {
        why,
        words,
        denied: denied.load(Ordering::Relaxed),
    }
}

/// The first half of [`open_read_only`]: `disk` behind the read-only wrapper, its Kura
/// partition found, and the wrapper's shared count of refused writes (taken before the disk
/// goes into the partition, so the tests can make the open try writes between the halves).
fn rescue_partition<D: Disk>(disk: D) -> Result<(RescueDisk<D>, Denied), Refused> {
    let mut disk = ReadOnlyDisk::new(disk);
    let denied = disk.counter();
    let (start, len) = match gpt::find(&mut disk, &KURA_POOL_TYPE) {
        Ok(Some(found)) => found,
        Ok(None) => {
            return Err(refusal(
                &denied,
                NoPool::NoPartition,
                "no Kura partition".into(),
            ));
        }
        Err(GptError::NoGpt) => {
            return Err(refusal(
                &denied,
                NoPool::Gpt(GptError::NoGpt),
                "no partition table".into(),
            ));
        }
        Err(e) => {
            return Err(refusal(
                &denied,
                NoPool::Gpt(e),
                format!("partition table: {e:?}"),
            ));
        }
    };
    let part = Partition::new(disk, start, len)
        .map_err(|e| refusal(&denied, NoPool::Partition, format!("Kura partition: {e:?}")))?;
    Ok((part, denied))
}

/// The second half of [`open_read_only`]: the pool on `part`, read-only with nothing replayed.
fn rescue_pool<D: Disk>(
    part: RescueDisk<D>,
    denied: &Denied,
) -> Result<Pool<RescueDisk<D>>, Refused> {
    // A damaged block at a purge guard is a guard that is not clear; no replay ran.
    let guards = fence_blocks(part.size() / BLOCK as u64);
    Pool::open(part, Mode::ReadOnly).map_err(|e| {
        refusal(
            denied,
            opened(e, guards, Replay::NotRun),
            format!("pool: {e:?}"),
        )
    })
}

/// The status of a rescue start that mounted no pool, `report` (`decide::classify`'s).
pub fn unmounted_status(report: StorageReport) -> RescueStatus {
    RescueStatus {
        storage: report,
        pool: None,
    }
}

/// Whether rescue publishes the node `name`: the tree's and the storage node, no other.
pub fn rescue_node(name: &str) -> bool {
    name == STORAGE_NODE || TREE_NODES.contains(&name)
}

/// The answer to the `GetStatus` request `msg`, which carried `handles` handles: `status`, or
/// `BAD_MESSAGE` for a malformed request or one with handles (the caller closes them).
pub fn get_status(
    msg: &[u8],
    handles: usize,
    status: RescueStatus,
) -> Result<RescueStatus, Status> {
    GetStatus::decode(msg)?;
    if handles != 0 {
        return Err(BAD_MESSAGE);
    }
    Ok(status)
}

/// What rescue answers a request on a storage connection (`handles` handles, closed by the
/// caller), with `status` what it found: the class for `StartupState`, `status` for
/// `GetStatus` (either `BAD_MESSAGE` when malformed or carrying a handle), `ACCESS_DENIED` for
/// a storage, limited or desktop open (no per-user mounts), else `UNSUPPORTED`.
pub fn storage_answer(
    header: &Header,
    msg: &[u8],
    handles: usize,
    status: RescueStatus,
) -> Result<Answer, Status> {
    match header.ordinal {
        STARTUP_STATE => startup_state(msg, handles, status.storage).map(Answer::Report),
        rescue::STATUS => get_status(msg, handles, status).map(Answer::Status),
        OPEN_STORAGE | OPEN_LIMITED | OPEN_DESKTOP => Err(denied()),
        _ => Err(UNSUPPORTED),
    }
}

/// A storage connection's answer that is not a bare status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// `StartupState`'s.
    Report(StorageReport),
    /// `GetStatus`'s.
    Status(RescueStatus),
}

/// The whole reply to `header`: `answer`'s message, or a bare status.
pub fn answer_bytes(header: &Header, answer: Result<Answer, Status>) -> Vec<u8> {
    match answer {
        Ok(Answer::Report(r)) => encoded(header, HEADER_LEN + REPORT_LEN, |b| r.encode(b)),
        Ok(Answer::Status(s)) => encoded(header, rescue::MAX, |b| s.encode(b)),
        Err(s) => status_bytes(header, s),
    }
}

/// The zone the export writes FAT times in (6K-6a): the `timezone` of the pool's own
/// `/etc/console.conf` (found by `who`'s lookup: the file is the system's, open to all), if
/// it reads and is a rule; else UTC. The pool's file, not the image's: the zone the system
/// on this pool kept its times in.
pub fn pool_zone<D: Disk>(fs: &mut Fs<D>, who: &Who) -> sumi_tz::Rule {
    let mut read = || -> Result<Vec<u8>, String> {
        let etc = fs
            .volume_root("etc")
            .map_err(|s| format!("etc: status {s}"))?;
        let file = fs
            .lookup(etc, "console.conf", who)
            .map_err(|s| format!("console.conf: status {s}"))?;
        fs.read(file, 0, sumi_config::console::FILE_MAX + 1)
            .map_err(|s| format!("console.conf: status {s}"))
    };
    sumi_config::console::load(read()).0.timezone
}

/// A bare status reply to `header`.
pub fn status_bytes(header: &Header, status: Status) -> Vec<u8> {
    let mut bytes = vec![0u8; HEADER_LEN];
    // A header always fits its own length.
    let _ = header.reply(status).encode(&mut bytes);
    bytes
}

/// A whole reply with the request's `txid`: at most `len` bytes, written by `encode`; a status
/// reply if it does not encode (as `conn.rs`'s `reply_with`).
fn encoded(
    header: &Header,
    len: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    match encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            bytes
        }
        Err(s) => status_bytes(header, s),
    }
}

/// Rescue makes no identity: nothing is created.
fn no_ids() -> Result<[u8; 16], Status> {
    Err(denied())
}

/// Who asks and when (6J-7): the kernel's stamp of a request and the clocks a check needs
/// (the validated wall time for the status report's ages, and the monotonic clock that bounds
/// a check session).
#[derive(Clone, Copy, Debug)]
pub struct Asker<'a> {
    pub stamp: &'a Stamp,
    pub wall: u64,
    pub clock: u64,
}

/// Sixteen random bytes, for a check session's token.
pub type Random = fn() -> Result<[u8; 16], Status>;

/// The handler state of a rescue mount (module docs): the read-only pool's tree and its
/// connections, each confined read-only; the one check session; and a second handle to the
/// pool's read-only disk, for the rewind view.
pub struct Served<D: Disk> {
    fs: Fs<D>,
    conns: BTreeMap<u64, Conn>,
    mount: Mount,
    checks: Checks,
    view: D,
    random: Random,
    /// Whether the menu's requests may read what administrators read
    /// (`sumi_rescue::ADMIN_READS`; tests turn it on to keep that path tested).
    admin_reads: bool,
    /// The export disk's admission and session, for this pool (KuraFS 6K-1b, `export.rs`;
    /// its requests since 6K-6a, [`Served::export_request`]).
    export: Option<Export>,
}

impl<D: Disk + Clone + 'static> Served<D> {
    /// The view of `pool` (rescue opens it read-only; `Mount::read_only` says how it is), with
    /// `view` a second handle to its disk ([`open_read_only`]'s) and `random` the source of a
    /// check's token.
    pub fn new(pool: Pool<D>, view: D, random: Random) -> Self {
        let mount = Mount {
            uuid: pool.uuid(),
            commit: pool.last_commit(),
            read_only: pool.mode() == Mode::ReadOnly,
        };
        let mut fs = Fs::new(pool, mount.uuid, no_ids);
        // The node `sys` (published at `/pool/sys`) browses the volume named `sys`, as before
        // KuraFS 6L-2b: rescue serves no system (nothing runs from `/pool`, its programs are
        // below `/boot`), consumes no trial and asks the record nothing, so a pool with no
        // default or a staged default still shows the volume it was made with.
        if let Ok(Some(vol)) = fs.pool_mut().volume(sumi_kurafs_serve::SYS_VOLUME) {
            let _ = fs.serve_system(vol);
        }
        Served {
            fs,
            conns: BTreeMap::new(),
            mount,
            checks: Checks::default(),
            view,
            random,
            admin_reads: sumi_rescue::ADMIN_READS,
            export: None,
        }
    }

    /// The export disk's admission for this pool (6K-1b), opening the disk with `open`: its
    /// context is the mounted pool's (`/dev/blk0`, its UUID).
    pub fn with_export(mut self, open: crate::export::Opener) -> Self {
        self.export = Some(Export::new(self.mount.uuid, open));
        self
    }

    /// The export disk's admission, if there is one.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn export(&mut self) -> Option<&mut Export> {
        self.export.as_mut()
    }

    /// When the loop must next call [`Served::expire`]: an admitted export session's end.
    pub fn deadline(&self) -> Option<u64> {
        self.export.as_ref().and_then(Export::deadline)
    }

    /// The clock reached `now_ns`: an admitted export session past its consent lets the disk
    /// go.
    pub fn expire(&mut self, now_ns: u64) {
        if let Some(x) = self.export.as_mut() {
            x.expire(now_ns);
        }
    }

    /// What rescue found: the pool's health from its recorded evidence, and the pool; once
    /// the pool has failed, `Stopped(Failed)` and no pool.
    pub fn status(&self) -> RescueStatus {
        let storage = mounted(self.fs.recorded_state());
        let pool = matches!(storage, StorageReport::Mounted(_)).then_some(self.mount);
        RescueStatus { storage, pool }
    }

    /// An open (module docs): `open::open`'s, for the rescue nodes only, with the new
    /// connection confined read-only, so a write flag below it is refused.
    pub fn open(&mut self, open: &OpenArgs<'_>) -> Result<u32, Status> {
        if open.from.is_none() && !rescue_node(open.path) {
            return Err(NOT_FOUND);
        }
        let got = crate::open::open(&mut self.fs, &mut self.conns, open, || 0)?;
        if let Some(c) = self.conns.get_mut(&open.conn) {
            c.access = dir::Access::ReadOnly;
        }
        Ok(got)
    }

    /// The whole reply to the request `msg` (whose `header` decoded) on `conn` from `asker`,
    /// with `handles` handles (closed by the caller); `None` for a connection it does not know.
    pub fn request(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        handles: usize,
        asker: Asker<'_>,
    ) -> Option<Vec<u8>> {
        let status = self.status();
        let c = self.conns.get_mut(&conn)?;
        let node = match c.at {
            At::Storage => {
                return Some(answer_bytes(
                    header,
                    storage_answer(header, msg, handles, status),
                ));
            }
            At::Tree(node) => node,
            // A node connection only opens.
            _ => return Some(status_bytes(header, UNSUPPORTED)),
        };
        // The menu's read-only requests (module docs), before the confinement, which refuses
        // everything but reads of the tree.
        if let Some(reply) = self.menu_request(conn, header, msg, handles, asker) {
            return Some(reply);
        }
        // The recovery export's requests (6K-6a), on the connection to the folder exported.
        if let Some(reply) = self.export_request(conn, node, header, msg, handles, asker) {
            return Some(reply);
        }
        let c = self.conns.get_mut(&conn)?;
        if let Some(code) = c.access.intercept(*header, msg, handles) {
            return Some(status_bytes(header, code));
        }
        let (kind, read, who) = (c.kind, c.read, c.who.clone());
        if needs_heap_room(kind, header.ordinal)
            && let Err(s) = heap_room()
        {
            return Some(status_bytes(header, s));
        }
        let fs = &mut self.fs;
        Some(match (kind, header.ordinal) {
            (kind::DIR, dir::READ_DIR) => match ReadDir::decode(msg)
                .and_then(|r| fs.read_dir(node, &who, r.cursor, dir::READ_DIR_MAX))
            {
                Ok((names, next_cursor)) => {
                    let reply = ReadDirReply {
                        next_cursor,
                        entries: names
                            .iter()
                            .map(|(name, kind)| Entry {
                                kind: *kind,
                                name: name.as_str(),
                            })
                            .collect(),
                    };
                    encoded(header, HEADER_LEN + 10 + dir::READ_DIR_MAX, |b| {
                        reply.encode(b)
                    })
                }
                Err(s) => status_bytes(header, s),
            },
            (_, file::STAT) => match Stat::decode(msg).and_then(|_| fs.stat(node)) {
                Ok(st) => encoded(header, StatReply::LEN, |b| {
                    StatReply {
                        size: st.size,
                        kind: st.kind,
                        uid: st.uid,
                        gid: st.gid,
                        mode: st.mode,
                        mtime_ns: st.mtime_ns,
                        file_id: st.file_id,
                        service_id: st.service_id,
                    }
                    .encode(b)
                }),
                Err(s) => status_bytes(header, s),
            },
            (kind::FILE, file::READ) => match Read::decode(msg) {
                Ok(_) if !read => status_bytes(header, denied()),
                Ok(r) => match fs.read(node, r.offset, (r.len as usize).min(READ_MAX)) {
                    Ok(data) => encoded(header, HEADER_LEN + 4 + data.len(), |b| {
                        ReadReply { bytes: &data }.encode(b)
                    }),
                    Err(s) => status_bytes(header, s),
                },
                Err(s) => status_bytes(header, s),
            },
            _ => status_bytes(header, UNSUPPORTED),
        })
    }

    /// The reply to one of the menu's read-only requests on a tree connection (module docs),
    /// or `None` when `header` names none of them. A request with handles is `BAD_MESSAGE`; the
    /// rewind view is `ACCESS_DENIED` without the administrator's reads (it names the pool, its
    /// commits, the homes that change and integrity findings); either may grow the heap, so it
    /// finds room first (`NO_SPACE`, as `conn.rs` does).
    fn menu_request(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        handles: usize,
        asker: Asker<'_>,
    ) -> Option<Vec<u8>> {
        let ordinal = header.ordinal;
        if ![kura_wire::MANAGE, rescue::REWIND].contains(&ordinal) {
            return None;
        }
        if handles != 0 {
            return Some(status_bytes(header, BAD_MESSAGE));
        }
        if ordinal == rescue::REWIND && !self.admin_reads {
            return Some(status_bytes(header, denied()));
        }
        if let Err(s) = heap_room() {
            return Some(status_bytes(header, s));
        }
        Some(match ordinal {
            rescue::REWIND => match RewindAsk::decode(msg) {
                Ok(ask) => {
                    let view = crate::rewind_view::answer(&mut self.view, ask);
                    encoded(header, rescue::REWIND_MAX, |b| view.encode(b))
                }
                Err(s) => status_bytes(header, s),
            },
            _ => {
                let page = KuraRequest::decode(msg).and_then(|q| {
                    self.fs.inspect_read_only(
                        &mut self.checks,
                        conn,
                        asker.stamp,
                        &q,
                        self.admin_reads,
                        asker.wall,
                        asker.clock,
                        self.random,
                    )
                });
                match page {
                    Ok(p) => encoded(header, kura_wire::MAX, |b| p.encode(b)),
                    Err(s) => status_bytes(header, s),
                }
            }
        })
    }

    /// The reply to one of the recovery export's requests (6K-6a, `export::wire`) on the tree
    /// connection `conn` at `node`, or `None` when `header` names none. A request with handles
    /// is `BAD_MESSAGE`; with no export disk wiring (`Served::with_export`) or no pool
    /// mounted, `ACCESS_DENIED`; it may grow the heap, so it finds room first (`NO_SPACE`).
    fn export_request(
        &mut self,
        conn: u64,
        node: Node,
        header: &Header,
        msg: &[u8],
        handles: usize,
        asker: Asker<'_>,
    ) -> Option<Vec<u8>> {
        if header.ordinal != rescue::EXPORT {
            return None;
        }
        if handles != 0 {
            return Some(status_bytes(header, BAD_MESSAGE));
        }
        if self.export.is_none() || self.status().pool.is_none() {
            return Some(status_bytes(header, denied()));
        }
        if let Err(s) = heap_room() {
            return Some(status_bytes(header, s));
        }
        let ask = match ExportAsk::decode(msg) {
            Ok(a) => a,
            Err(s) => return Some(status_bytes(header, s)),
        };
        let answer = match ask {
            ExportAsk::Inspect => self.export.as_mut()?.ask_inspect(conn),
            ExportAsk::Admit { digest, access } => {
                self.export
                    .as_mut()?
                    .ask_admit(conn, digest, access, asker.clock)
            }
            ExportAsk::Plan {
                target,
                best_effort,
                skip_collisions,
            } => self.export_plan(conn, node, &target, best_effort, skip_collisions, asker),
            ExportAsk::End => self.export.as_mut()?.ask_end(conn),
        };
        Some(encoded(header, rescue::EXPORT_MAX, |b| answer.encode(b)))
    }

    /// The plan of the export of `node` (the connection's folder) into `target`: only what
    /// everyone may read (`select_public`, owner ruling 20), the zone from the pool's own
    /// `/etc/console.conf`, then `export::wire`'s plan.
    fn export_plan(
        &mut self,
        conn: u64,
        node: Node,
        target: &str,
        best_effort: bool,
        skip_collisions: bool,
        asker: Asker<'_>,
    ) -> ExportAnswer {
        let source_refused = |text| refused(ExportRefusal::Source, text);
        let Some(export) = self.export.as_mut() else {
            return refused(ExportRefusal::Order, "There is no export disk.");
        };
        if let Err(a) = export.may_plan(conn) {
            return a;
        }
        let Node::In { vol, obj } = node else {
            return source_refused("Choose a folder inside a home or a volume.");
        };
        match self.fs.stat(node) {
            Ok(st) if st.kind == kind::DIR => {}
            Ok(_) => return source_refused("Choose a folder, not a file."),
            Err(_) => return source_refused("The folder could not be read."),
        }
        // The connection was opened through the tree as the console, whose every directory
        // on the way was searched for it (`Fs::lookup`), so the folder is reachable; whether
        // everyone may list it, and all below it, is `select_public`'s to judge.
        let selection = match select_public(self.fs.pool_mut(), View::Live, vol, obj, true) {
            Ok(s) => s,
            Err(_) => return source_refused("The pool could not be read: nothing is exported."),
        };
        if private_folder(&selection) {
            return source_refused(
                "Not everyone may read this folder, and the recovery console exports only what                  everyone may read.",
            );
        }
        let zone = match self.conns.get(&conn).map(|c| c.who.clone()) {
            Some(who) => pool_zone(&mut self.fs, &who),
            None => sumi_tz::Rule::UTC,
        };
        let target = rescue::target_parts(target)
            .unwrap_or_default()
            .into_iter()
            .map(String::from)
            .collect();
        let ask = PlanAsk {
            source: SourceId {
                pool: self.mount.uuid,
                commit: self.mount.commit,
            },
            dir: FileRef { vol, obj },
            selection,
            target,
            best_effort,
            skip_collisions,
            zone,
            clock_ns: asker.clock,
            wall_ns: asker.wall,
        };
        match self.export.as_mut() {
            Some(x) => x.ask_plan(conn, ask),
            None => refused(ExportRefusal::Order, "There is no export disk."),
        }
    }

    /// The connection `conn` closed: a check its starter last polled on ends with it.
    pub fn closed(&mut self, conn: u64) {
        self.conns.remove(&conn);
        self.checks.closed(conn);
        // The export session it owned ends with it (6K-1b).
        if let Some(x) = self.export.as_mut() {
            x.connection_closed(conn);
        }
    }

    /// The pool back (tests: what its disk refused).
    #[cfg(test)]
    pub fn into_pool(self) -> Pool<D> {
        self.fs.into_pool()
    }
}

#[cfg(test)]
mod tests;
