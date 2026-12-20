//! The export disk, `/dev/blk1` (KuraFS 6K-1b; owner ruling Q8: one export disk, blk1, in
//! rescue only; invariants K-E3, K-R2, D15), host-compiled: the device under
//! `sumi-kurafs-serve`'s admission and sessions.
//!
//! - **The device** ([`ExportDisk`]): a `sumi_fat::Device` over the block adapter
//!   ([`BlkDisk`]): each `DiskError` onto the `DeviceError` of the same name ([`device_error`]),
//!   so a request that timed out or a connection the driver closed is `Gone`. It reports the
//!   medium generation the driver gave at the open ([`sumi_fat::Device::generation`]), which
//!   admission binds into the disk's identity: a medium change the driver saw between
//!   inspection and admission is `Changed`.
//! - **Inspection** ([`Export::inspect`]): a connection opened with [`INSPECT_FLAGS`] (no
//!   `WRITE`, so the driver refuses every write on it), given to `export::inspect` and closed
//!   when it returns.
//! - **Admission** ([`Export::admit`]): `Sessions::admit`, whose opener asks the driver for a
//!   connection with [`ADMIT_FLAGS`] (`WRITE`) only once the busy check and the consent passed
//!   (identity, age, access), retrying `BUSY`, `NOT_FOUND` and `UNAVAILABLE` for
//!   [`ADMIT_RETRY_NS`] (the driver may not yet have seen the inspection's connection close;
//!   `sumi-blk` admits a writer only alone). Every open waits for its reply at least
//!   `blk::OPEN_REPLY_NS` (`blk::EXPORT_REPLY_FLOOR_NS`, `blk::open_retrying`). The admission
//!   runs on the rescue loop's one thread (6K-6 calls it), so it stalls that loop: a disk that
//!   stays `BUSY` for 2 s of retries; a hung `nsd` or driver for up to about 7 s (the last
//!   try's 5 s reply wait past the window), plus the open's `GetInfo` and attach requests
//!   (`BLK_REQUEST_NS` each). Inspection alone can wait up to 5 s for its open's reply.
//! - **The context** ([`Export::context`]): the pool being exported from, as rescue mounted it:
//!   its node, `/dev/blk0` ([`BLK0`]), and its UUID. The pool's disk is never given to
//!   admission: only [`Export`]'s opener makes an [`ExportDisk`], and it names
//!   [`EXPORT_NODE`] itself.
//! - **Sessions**: the owner is the server's connection id (never reused); a closed
//!   connection ends its session ([`Export::connection_closed`]), and an admitted session not
//!   opened before its consent ends is released ([`Export::deadline`], [`Export::expire`]:
//!   the rescue loop waits until the deadline). Every time here is the monotonic clock
//!   (`clock_get`, nanoseconds since boot), the clock `port_wait` deadlines are given on.
//! - **The start's probe** ([`probe`], [`probe_line`]): rescue opens the export disk once
//!   without `WRITE`, asks its size and closes it, and logs `rescue: export disk /dev/blk1, N
//!   sectors` or `rescue: no export disk` (also when its driver is gone, which admission
//!   calls `Gone` too: [`open_error`]). It reads no sector.
//!
//! - **The wire** (6K-6a, [`wire`]): the recovery export's requests on a tree connection
//!   (inspect, admit by the digest shown, plan, end), answered over the steps above; the run,
//!   the console's screens and `Watch` are 6K-6b and 6K-6c.

use sumi_fat::{Device, DeviceError};
use sumi_kurafs::{Disk, DiskError};
use sumi_kurafs_serve::export::{
    AdmitRefusal, Candidate, Consent, Context, EXPORT_NODE, OpenRefusal, Session, Sessions, inspect,
};
use sumi_proto::{NOT_FOUND, Status, UNAVAILABLE, dir};

#[cfg(target_os = "sumi")]
use crate::blk::EXPORT_REPLY_FLOOR_NS;
use crate::blk::{BLK0, BlkDisk, Link};

/// How inspection opens the export disk: with no flag, so the driver refuses its every write.
pub const INSPECT_FLAGS: u32 = 0;
/// How admission opens it, once the consent passed: to write.
pub const ADMIT_FLAGS: u32 = dir::WRITE;
/// How long inspection and the probe try the node again: no retry (rescue started after its
/// keep wait); the one try still waits for its reply (`blk::OPEN_REPLY_NS`).
pub const INSPECT_RETRY_NS: u64 = 0;
/// How long admission tries again a `BUSY`, a node not there or a driver gone before it gives
/// up; each try waits for its reply as inspection's does.
pub const ADMIT_RETRY_NS: u64 = 2_000_000_000;

/// A link to the export disk's driver, boxed so that one [`Export`] serves Sumi's channel and
/// the tests' fake alike.
pub type ExportLink = Box<dyn Link>;
/// Opens the export disk with these flags, trying again for this long (`blk::open_node`):
/// the link, or the status of the open.
pub type Opener = Box<dyn FnMut(u32, u64) -> Result<ExportLink, Status>>;

/// The `DeviceError` of the same name.
pub fn device_error(e: DiskError) -> DeviceError {
    match e {
        DiskError::Io => DeviceError::Io,
        DiskError::Gone => DeviceError::Gone,
        DiskError::OutOfRange => DeviceError::OutOfRange,
        DiskError::Unaligned => DeviceError::Unaligned,
    }
}

/// An open that failed: the node not there, or its driver gone (a dead mount), is `Gone`
/// (no disk in the bay); anything else (`BUSY` past the wait, a refusal, a timed-out open
/// included) is `Io`.
pub fn open_error(s: Status) -> DeviceError {
    if s == NOT_FOUND || s == UNAVAILABLE {
        DeviceError::Gone
    } else {
        DeviceError::Io
    }
}

/// The export disk behind a link (module docs).
pub struct ExportDisk<L: Link>(BlkDisk<L>);

impl<L: Link> ExportDisk<L> {
    /// The disk behind `link`: its geometry and generation read, an object attached. A
    /// driver that closed the connection or did not answer is `Gone`, any other failure `Io`
    /// (`BlkDisk::open_typed`).
    pub fn open(link: L) -> Result<Self, DeviceError> {
        BlkDisk::open_typed(link)
            .map(ExportDisk)
            .map_err(|(e, _)| device_error(e))
    }
}

impl<L: Link> Device for ExportDisk<L> {
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        self.0.read(off, buf).map_err(device_error)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        self.0.write(off, buf).map_err(device_error)
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        self.0.flush().map_err(device_error)
    }
    fn generation(&self) -> Option<u64> {
        Some(self.0.generation())
    }
}

/// The export disk's admission and its one session, for the pool rescue mounted (module
/// docs).
pub struct Export {
    sessions: Sessions<ExportDisk<ExportLink>>,
    open: Opener,
    source_pool: [u8; 16],
    /// What each connection was shown, and the planned export (6K-6a, [`wire`]).
    asks: wire::Asks,
}

impl Export {
    /// For the pool `source_pool` (its UUID), opening the export disk with `open`.
    pub fn new(source_pool: [u8; 16], open: Opener) -> Self {
        Export {
            sessions: Sessions::default(),
            open,
            source_pool,
            asks: wire::Asks::default(),
        }
    }

    /// What admission compares a disk with: the mounted pool's node and UUID.
    pub fn context(&self) -> Context<'static> {
        Context {
            source_node: BLK0,
            source_pool: self.source_pool,
        }
    }

    /// Step 1 (module docs): the export disk on a connection without `WRITE`, closed when
    /// this returns; what it is, or why it cannot be exported to. An open that failed is
    /// `Volume(Device(_))` ([`open_error`]).
    pub fn inspect(&mut self) -> Result<Candidate, AdmitRefusal> {
        let ctx = self.context();
        let link =
            (self.open)(INSPECT_FLAGS, INSPECT_RETRY_NS).map_err(|s| refusal(open_error(s)))?;
        let dev = ExportDisk::open(link).map_err(refusal)?;
        inspect(EXPORT_NODE, dev, &ctx)
    }

    /// Step 3 (module docs): `candidate` admitted for `owner` (the connection that asked) by
    /// `consent` at `now_ns` (the monotonic clock, `clock_get`), through `Sessions::admit`: the
    /// writer is opened only after the busy check and the consent passed.
    pub fn admit(
        &mut self,
        candidate: Candidate,
        consent: Consent,
        owner: u64,
        now_ns: u64,
    ) -> Result<&mut Session<ExportDisk<ExportLink>>, AdmitRefusal> {
        let ctx = self.context();
        let open = &mut self.open;
        self.sessions.admit(
            candidate,
            consent,
            || ExportDisk::open(open(ADMIT_FLAGS, ADMIT_RETRY_NS).map_err(open_error)?),
            &ctx,
            owner,
            now_ns,
        )
    }

    /// `owner`'s live session.
    pub fn session(&mut self, owner: u64) -> Option<&mut Session<ExportDisk<ExportLink>>> {
        self.sessions.get(owner)
    }

    /// Whether a session holds the export disk (the tests ask; 6K-6c's menu will).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn busy(&self) -> bool {
        self.sessions.busy()
    }

    /// The connection `owner` closed: what it was shown and planned is dropped (the
    /// destination first, so the disk frees), and its session ends.
    pub fn connection_closed(&mut self, owner: u64) {
        self.let_go(owner);
        self.sessions.connection_closed(owner);
    }

    /// When an admitted session's consent ends, if one waits to be opened (the monotonic
    /// clock, `clock_get`: a `port_wait` deadline as it is).
    pub fn deadline(&self) -> Option<u64> {
        self.sessions.deadline()
    }

    /// Releases an admitted session past its consent at `now_ns` (the monotonic clock).
    pub fn expire(&mut self, now_ns: u64) {
        self.sessions.expire(now_ns);
    }
}

/// A device error as an admission refusal.
fn refusal(e: DeviceError) -> AdmitRefusal {
    AdmitRefusal::Volume(OpenRefusal::Device(e))
}

/// The start's probe (module docs): the export disk's size in sectors behind `link`, which
/// the caller opened without `WRITE`; the link is closed when this returns.
pub fn probe<L: Link>(link: L) -> Result<u64, DeviceError> {
    let disk = ExportDisk::open(link)?;
    Ok(disk.size() / sumi_kurafs::SECTOR as u64)
}

/// The start's log line for what the probe found: the size, no export disk (the node not
/// there, or its driver gone: what [`open_error`] calls `Gone`), or why it could not be used.
pub fn probe_line(found: Result<u64, Result<DeviceError, Status>>) -> String {
    match found {
        Ok(sectors) => format!("rescue: export disk {EXPORT_NODE}, {sectors} sectors"),
        Err(Err(s)) if s == NOT_FOUND => "rescue: no export disk".to_string(),
        Err(Err(s)) if s == UNAVAILABLE => {
            "rescue: no export disk (its driver is gone)".to_string()
        }
        Err(Err(s)) => format!("rescue: export disk {EXPORT_NODE} not opened: status {s}"),
        Err(Ok(e)) => format!("rescue: export disk {EXPORT_NODE} not usable: {e:?}"),
    }
}

/// The export disk's opener on Sumi: [`EXPORT_NODE`], never another node.
#[cfg(target_os = "sumi")]
pub fn open_export() -> Opener {
    Box::new(|flags, retry_ns| {
        crate::blk::open_node(EXPORT_NODE, retry_ns, EXPORT_REPLY_FLOOR_NS, flags)
            .map(|c| Box::new(c) as ExportLink)
    })
}

/// The start's probe on Sumi: [`probe_line`] for the export disk opened once, without
/// `WRITE`, with no retry (its reply still waited for: `blk::open_retrying`).
#[cfg(target_os = "sumi")]
pub fn probe_export() -> String {
    let found = crate::blk::open_node(
        EXPORT_NODE,
        INSPECT_RETRY_NS,
        EXPORT_REPLY_FLOOR_NS,
        INSPECT_FLAGS,
    )
    .map_err(Err)
    .and_then(|c| probe(c).map_err(Ok));
    probe_line(found)
}

pub mod wire;

#[cfg(test)]
pub(crate) mod tests;
