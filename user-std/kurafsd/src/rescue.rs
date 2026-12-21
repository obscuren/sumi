//! Rescue mode (6J-4b; recovery spec "Entry and trust", "Admission before root selection" and
//! "Host and guest ordering"), host-compiled: `kurafsd rescue` opens the pool read-only and
//! serves an immutable source. Stage 7D [`actions`] can retire that entire
//! mount for one separately authorized change. The only writable storage for a recovery
//! copy is a separately admitted export destination (Stage 7C, K-E3).
//! Without a mounted tree, [`blank`] can inspect a primary disk for
//! installation. It needs a launch serial, pinned media, two whole-disk
//! reads and typed confirmation before its first write (Stage 7F).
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
//!   `ACCESS_DENIED`; the server refuses write flags first ([`OPEN_FLAGS`]). Reads need
//!   both the opener's F1 permissions and public access through the live tree
//!   ([`public::Connections`]). The same rule applies to browsing and export.
//! - **The status.** On a storage connection `StartupState` answers the storage class and
//!   `kura::rescue::GetStatus` the [`RescueStatus`]: the class, the pool's UUID and commit,
//!   and that it is mounted read-only. A mounted pool's class is its health from its
//!   recorded evidence (`Fs::recorded_state`), not `ReadOnly` for the mount, so the rescue
//!   model gives it the access of its health (`sumi_rescue::Access`).
//! - **Inspection** (K-R5, 7B). Public requests provide health and a
//!   redacted check. A protected read requires a private verifier reply
//!   for this caller, connection, mount, root and exact question. Only
//!   the result is returned. The tree connection remains public.

#[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
pub(crate) mod actions;
#[cfg_attr(not(test), allow(dead_code))]
mod authority;
#[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
pub(crate) mod blank;
mod copying;
#[cfg_attr(not(test), allow(dead_code))]
mod inputs;
mod install;
#[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
mod password;
mod public;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sumi_abi::Stamp;

use sumi_kurafs::format::history::fence_blocks;
use sumi_kurafs::gpt::{self, GptError, KURA_POOL_TYPE};
use sumi_kurafs::{BLOCK, Disk, DiskError, Mode, Partition, Pool};
use sumi_kurafs_serve::export::{FileRef, PublicAccess, SourceId, View};
use sumi_kurafs_serve::{Checks, Fs, Node};
use sumi_proto::dir::{self, Entry, ReadDir, ReadDirReply};
use sumi_proto::file::{self, READ_MAX, Read, ReadReply, Stat, StatReply};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::kura::rescue::{
    self, ExportAnswer, ExportAsk, ExportRefusal, GetStatus, Mount, RescueStatus,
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
use crate::open::{At, OpenArgs, STORAGE_NODE, TREE_NODES};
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

    /// Writes and flushes refused across all views, including admission.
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
    fn revalidate(&mut self) -> Result<(), DiskError> {
        self.inner.lock().map_err(|_| DiskError::Gone)?.revalidate()
    }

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
    /// included. The guest reports this even when the device will be retried.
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
/// `/etc/console.conf`, only if publicly reachable, readable by `who` and a valid rule,
/// else UTC. The pool's file, not the image's: the zone the system
/// on this pool kept its times in.
pub fn pool_zone<D: Disk>(fs: &mut Fs<D>, who: &Who) -> sumi_tz::Rule {
    let mut read = || -> Result<Vec<u8>, String> {
        let etc = fs
            .volume_root("etc")
            .map_err(|s| format!("etc: status {s}"))?;
        // The helper reads without going through a file connection. Check
        // the volume, parent and file before Fs::read (which assumes F1).
        public::check_root(fs, etc, who).map_err(|s| format!("etc: status {s}"))?;
        let file = public::resolve(fs, etc, "console.conf", who)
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
    conns: public::Connections,
    mount: Mount,
    checks: Checks,
    view: D,
    random: Random,
    /// One slot on this mount, shared by no other service instance.
    authority: authority::Authority,
    /// Never holds an extra disk or tree handle.
    proposal: Option<actions::Proposal>,
    /// From the immutable boot module alone. Missing or malformed pins
    /// disable reinstall without disabling public recovery.
    install_pin: Option<sumi_install::Pin>,
    #[cfg(target_os = "sumi")]
    verifier: Option<password::Endpoint>,
    /// The export disk's admission and session, for this pool (KuraFS 6K-1b, `export.rs`;
    /// its requests since 6K-6a, [`Served::export_request`]).
    export: Option<Export>,
    copy: Option<copying::CopySession>,
}

impl<D: Disk> Served<RescueDisk<D>> {
    /// Keep a counter, never a device handle, past the end of service.
    /// Dropping the last connection and mount is part of the interval
    /// being measured. A clean open alone cannot attest to later reads.
    pub fn source_refusals(&self) -> impl Fn() -> u64 + use<D> {
        let count = self.view.clone().into_inner().counter();
        move || count.load(Ordering::Relaxed)
    }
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
            conns: public::Connections::default(),
            mount,
            checks: Checks::default(),
            view,
            random,
            authority: authority::Authority::default(),
            proposal: None,
            install_pin: None,
            #[cfg(target_os = "sumi")]
            verifier: None,
            export: None,
            copy: None,
        }
    }

    /// The export disk's admission for this pool (6K-1b), opening the disk with `open`: its
    /// context is the mounted pool's (`/dev/blk0`, its UUID).
    pub fn with_export(mut self, open: crate::export::Opener) -> Self {
        #[cfg(target_os = "sumi")]
        {
            self.install_pin = install::boot_pin();
        }
        self.export = Some(Export::new(self.mount.uuid, open));
        self
    }

    /// The export disk's admission, if there is one.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn export(&mut self) -> Option<&mut Export> {
        self.export.as_mut()
    }

    /// Wake for the first expiring permission, including an unanswered
    /// challenge while an independently admitted export is active.
    pub fn deadline(&self) -> Option<u64> {
        self.authority
            .deadline()
            .into_iter()
            .chain(self.proposal.as_ref().map(|p| p.deadline))
            .chain(self.checks.deadline())
            .chain(self.export.as_ref().and_then(Export::deadline))
            .chain(self.copy.as_ref().map(|c| c.deadline))
            .min()
    }

    /// All deadlines are monotonic nanoseconds on the serving loop's clock.
    pub fn expire(&mut self, now_ns: u64) {
        self.authority.expire(now_ns);
        self.proposal.take_if(|p| now_ns >= p.deadline);
        self.checks.expire(now_ns);
        if let Some(copy) = self.copy.as_ref().filter(|c| now_ns >= c.deadline) {
            let conn = copy.conn;
            self.end_copy(conn);
        }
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

    /// Open a rescue node or a publicly reachable child. Each accepted
    /// connection is confined read-only for its lifetime on this mount.
    pub fn open(&mut self, open: &OpenArgs<'_>) -> Result<u32, Status> {
        if open.from.is_none() && !rescue_node(open.path) {
            return Err(NOT_FOUND);
        }
        self.conns.open(&mut self.fs, open)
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
    ) -> Option<Vec<u8>>
    where
        D: Send,
    {
        let status = self.status();
        let c = self.conns.get(conn)?;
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
        // An export offer always leads back through a fresh review.
        if header.ordinal == rescue::EXPORT {
            self.proposal = None;
        }
        // The recovery export's requests (6K-6a), on the connection to the folder exported.
        if let Some(reply) = self.export_request(conn, node, header, msg, handles, asker) {
            return Some(reply);
        }
        let c = self.conns.get(conn)?;
        // Already confined to ReadOnly. CONFINE can only reaffirm it.
        let mut access = c.access;
        if let Some(code) = access.intercept(*header, msg, handles) {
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
                .and_then(|r| public::read_dir(fs, node, &who, r.cursor))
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

    /// Public inspection only. Reject the rewind ordinal before decoding
    /// its private arguments and leave the authority slot untouched.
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
        if ordinal == rescue::REWIND {
            return Some(status_bytes(header, denied()));
        }
        if let Err(s) = heap_room() {
            return Some(status_bytes(header, s));
        }
        let page = KuraRequest::decode(msg).and_then(|q| {
            self.fs.inspect_read_only(
                &mut self.checks,
                conn,
                asker.stamp,
                &q,
                false,
                asker.wall,
                asker.clock,
                self.random,
            )
        });
        Some(match page {
            Ok(p) => encoded(header, kura_wire::MAX, |b| p.encode(b)),
            Err(s) => status_bytes(header, s),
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
    ) -> Option<Vec<u8>>
    where
        D: Send,
    {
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
        // Export progress and review text are for the original opener.
        // A transferred connection alone cannot carry permission.
        self.authority.closed(conn);
        let copying = matches!(
            ask,
            ExportAsk::Select { .. }
                | ExportAsk::Run { .. }
                | ExportAsk::Poll { .. }
                | ExportAsk::Cancel { .. }
        );
        if header.txid == 0 || (copying && !self.copy_caller(conn, asker.stamp)) {
            return Some(status_bytes(header, denied()));
        }
        let answer = match ask {
            ExportAsk::Admit { .. } if self.copy.is_some() => {
                refused(ExportRefusal::Order, "End the current export first.")
            }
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
            ExportAsk::Select { ref owner, .. } if !owner.is_empty() => {
                return Some(status_bytes(header, denied()));
            }
            ExportAsk::Select { .. } => self.select_public(conn, node, ask, asker),
            ExportAsk::Run { token, privacy } => self.run_export(conn, asker, token, privacy, None),
            ExportAsk::Poll { token } => self.poll_copy(conn, asker, token, false),
            ExportAsk::Cancel { token } => self.poll_copy(conn, asker, token, true),
            ExportAsk::End => self.end_copy(conn),
        };
        Some(encoded(header, rescue::EXPORT_MAX, |b| answer.encode(b)))
    }

    /// The plan of the export of `node` (the connection's folder) into `target`: only what
    /// everyone and the opener may read ([`PublicAccess`]), the zone from the pool's own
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
        // Only public::Connections can install a tree connection. Bind the
        // ancestry proof to this exact node on the same immutable mount and
        // use its opener for every descendant, never the request's sender.
        let Some(c) = self.conns.get(conn) else {
            return source_refused("The folder is no longer open.");
        };
        let reachable = self.mount.read_only && c.at == At::Tree(node);
        let selection = match PublicAccess::new(&c.who).select(
            self.fs.pool_mut(),
            View::Live,
            vol,
            obj,
            reachable,
        ) {
            Ok(s) => s,
            Err(_) => return source_refused("The pool could not be read: nothing is exported."),
        };
        if private_folder(&selection) {
            return source_refused(
                "Not everyone may read this folder. The recovery console can only export public files.",
            );
        }
        let zone = pool_zone(&mut self.fs, &c.who);
        let Some(parts) = rescue::target_parts(target) else {
            return source_refused("Choose a valid folder on the export disk.");
        };
        let target = parts.into_iter().map(String::from).collect();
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
        self.authority.closed(conn);
        self.proposal.take_if(|p| p.connection() == conn);
        self.conns.close(conn);
        self.checks.closed(conn);
        self.copy.take_if(|c| c.conn == conn);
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
