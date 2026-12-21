//! A block node as a Kura [`Disk`] (stage 2's `kuratest` adapter, moved here; plan item 47):
//! `/dev/blk0`, and since 6K-1b the export disk `/dev/blk1` (`export.rs`).
//!
//! One memory object of [`BLK_VMO_BYTES`] is attached to the driver; each read or write is
//! checked (aligned, in range) before any request and moved through the object in requests of
//! at most [`IO_BYTES`], one after another.
//!
//! **Item 47.** A request that gets no reply within [`BLK_REQUEST_NS`], and a connection the
//! driver closed, are [`DiskError::Gone`], which fails the pool (library rule): `kurafsd` logs
//! it and exits, and its restart reopens the last commit. After a timeout the object is
//! detached and a fresh one attached before any further request, so a late completion cannot
//! land in the next request's buffer. Any other error of the protocol is [`DiskError::Io`].
//!
//! The system is reached through a [`Link`], so the rules above are host-tested with a fake
//! one. The Sumi build implements it with `Channel`.

use sumi_abi::{Error, Handle};
use sumi_kurafs::{Disk, DiskError, SECTOR};
use sumi_proto::block::{self, AttachVmo, Attached, DetachVmo, Flush, GetInfo, Info, Io};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{BUSY, NOT_FOUND, OK, Status, UNAVAILABLE, dir};

/// How a normal start opens `/dev/blk0` (`mount::open_disk_pool`): to write.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub const NORMAL_BLK_FLAGS: u32 = dir::WRITE;
/// How rescue mode opens `/dev/blk0` (6J-4b, `mount::mount_rescue`): with no flag, so the
/// driver refuses its every write (`sumi-blk`: `ACCESS_DENIED` for a client not opened with
/// `WRITE`), below the read-only disk (`rescue::ReadOnlyDisk`).
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub const RESCUE_BLK_FLAGS: u32 = 0;

/// Maximum reply delay per block request, including GetInfo and attach.
pub const BLK_REQUEST_NS: u64 = 5_000_000_000;
const EXPORT_REPLY_FLOOR_NS: u64 = BLK_REQUEST_NS;

/// Keep the path and its reply policy together. The system disk uses
/// the original startup window. Even with no retries, an export probe
/// must leave time for its first reply.
#[derive(Clone, Copy)]
pub enum BlkNode {
    System,
    Export,
}

impl BlkNode {
    /// Select the fixed system node or the separately attached export
    /// node. The operator cannot substitute a path from the request.
    pub fn path(self) -> &'static str {
        match self {
            Self::System => "/dev/blk0",
            Self::Export => sumi_kurafs_serve::export::EXPORT_NODE,
        }
    }

    /// Minimum time to await each open reply, in nanoseconds.
    /// A zero retry window still permits one bounded export probe.
    pub fn reply_floor_ns(self) -> u64 {
        match self {
            Self::System => 0,
            Self::Export => EXPORT_REPLY_FLOOR_NS,
        }
    }
}

/// How long between tries while a block node is not there, its driver is gone or it is
/// `BUSY` ([`open_retrying`]).
pub const RETRY_NS: u64 = 50_000_000;

/// Opens a block node, trying again while it answers `NOT_FOUND`, `UNAVAILABLE` or `BUSY`
/// until `retry_ns` from now (`clock` is the monotonic clock, `clock_get`; `sleep` waits): the
/// node not there yet while `devd` starts its driver, or the driver not yet having seen an
/// earlier connection close. `open(reply_by)` tries once, waiting for the reply until the
/// deadline `reply_by`: the end of the retry window, or `reply_floor_ns` from the try if that
/// is later. The status of the last try once the window is over, or of the first other
/// refusal.
///
/// - `/dev/blk0` (`BlkNode::System`, 0): every try's reply deadline is the window's end,
///   as before 6K-1b.
/// - The export disk ([`EXPORT_REPLY_FLOOR_NS`]): a window of 0 is one try with a bounded wait
///   for its reply, never a deadline already past (6K-1b round 2: `nsd` answers from another
///   process, and a wait with a past deadline checks once and times out).
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub fn open_retrying<T>(
    retry_ns: u64,
    reply_floor_ns: u64,
    mut clock: impl FnMut() -> u64,
    mut sleep: impl FnMut(u64),
    mut open: impl FnMut(u64) -> Result<T, Status>,
) -> Result<T, Status> {
    let end = clock().saturating_add(retry_ns);
    loop {
        let reply_by = end.max(clock().saturating_add(reply_floor_ns));
        match open(reply_by) {
            Ok(t) => return Ok(t),
            Err(s)
                if (s == NOT_FOUND || s == UNAVAILABLE || s == BUSY)
                    && clock().saturating_add(RETRY_NS) < end =>
            {
                sleep(RETRY_NS)
            }
            Err(s) => return Err(s),
        }
    }
}
/// The memory object the disk reads into and writes from.
pub const BLK_VMO_BYTES: usize = 1 << 20;
/// The most one request moves: [`block::MAX_SECTORS_PER_IO`] sectors (64 KiB).
const IO_BYTES: usize = block::MAX_SECTORS_PER_IO as usize * SECTOR;
/// Room for any reply of the block protocol.
const REPLY_MAX: usize = 64;

/// What the adapter needs of the system: the disk connection and memory objects.
pub trait Link {
    /// Sends `request` (a whole message; the `txid` is set here) on the disk connection, with
    /// a transferable duplicate of the object `give` if there is one, and waits at most
    /// `timeout_ns` for its reply into `reply`: the reply's length. `TimedOut` when no reply
    /// came in time; `PeerClosed` once the driver closed the connection.
    fn call(
        &mut self,
        request: &mut [u8],
        give: Option<Handle>,
        reply: &mut [u8],
        timeout_ns: u64,
    ) -> Result<usize, Error>;
    /// A new memory object of `bytes`.
    fn create(&mut self, bytes: u64) -> Result<Handle, Error>;
    fn read(&mut self, vmo: Handle, off: u64, buf: &mut [u8]) -> Result<(), Error>;
    fn write(&mut self, vmo: Handle, off: u64, buf: &[u8]) -> Result<(), Error>;
    fn close(&mut self, h: Handle);
}

/// A boxed link is a link (the export disk's opener hands one out: `export.rs`).
impl<T: Link + ?Sized> Link for Box<T> {
    fn call(
        &mut self,
        request: &mut [u8],
        give: Option<Handle>,
        reply: &mut [u8],
        timeout_ns: u64,
    ) -> Result<usize, Error> {
        (**self).call(request, give, reply, timeout_ns)
    }
    fn create(&mut self, bytes: u64) -> Result<Handle, Error> {
        (**self).create(bytes)
    }
    fn read(&mut self, vmo: Handle, off: u64, buf: &mut [u8]) -> Result<(), Error> {
        (**self).read(vmo, off, buf)
    }
    fn write(&mut self, vmo: Handle, off: u64, buf: &[u8]) -> Result<(), Error> {
        (**self).write(vmo, off, buf)
    }
    fn close(&mut self, h: Handle) {
        (**self).close(h)
    }
}

/// The disk at the other end of a [`Link`] (module docs).
pub struct BlkDisk<L: Link> {
    link: L,
    /// The attached object and its id.
    vmo: Handle,
    id: u32,
    /// A request timed out: the object is replaced before the next request.
    stale: bool,
    /// The driver closed the connection: every request is `Gone`.
    gone: bool,
    /// The disk's size in sectors of [`SECTOR`] bytes (its size in bytes does not overflow,
    /// checked by [`BlkDisk::open`]).
    sectors: u64,
    read_only: bool,
    /// Only a new installation binds the host-provided launch serial.
    /// Normal and preserving opens still identify the existing pool.
    target: Option<u64>,
    /// The medium generation `GetInfo` reported at the open (invariant D17: it holds for the
    /// life of this connection, since the driver ends its clients when it changes).
    generation: u64,
}

/// The status of a reply (`Io` if it does not decode).
fn reply_status(reply: &[u8]) -> Result<Status, DiskError> {
    Header::decode(reply)
        .map(|h| h.status)
        .map_err(|_| DiskError::Io)
}

impl<L: Link> BlkDisk<L> {
    /// The disk behind `link`: reads its geometry and attaches a new object. `Err` says why.
    pub fn open(link: L) -> Result<BlkDisk<L>, String> {
        Self::open_typed(link).map_err(|(_, why)| why)
    }

    /// [`BlkDisk::open`], its error typed too (6K-1b): a driver that closed the connection or
    /// did not answer `GetInfo` in time is `Gone`, as a later request would be; the attach's
    /// error is its own; anything else is `Io`.
    #[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
    pub fn open_typed(mut link: L) -> Result<BlkDisk<L>, (DiskError, String)> {
        let io = |why: String| (DiskError::Io, why);
        let mut request = [0u8; HEADER_LEN];
        let n = GetInfo
            .encode(&mut request)
            .map_err(|_| io("encode GetInfo".to_string()))?;
        let mut reply = [0u8; REPLY_MAX];
        let len = link
            .call(&mut request[..n], None, &mut reply, BLK_REQUEST_NS)
            .map_err(|e| {
                let kind = match e {
                    Error::TimedOut | Error::PeerClosed => DiskError::Gone,
                    _ => DiskError::Io,
                };
                (kind, format!("GetInfo: {e:?}"))
            })?;
        let info = Info::decode(reply.get(..len).unwrap_or(&reply))
            .map_err(|s| io(format!("GetInfo reply: status {s}")))?;
        if info.sector_size != SECTOR as u32 {
            return Err(io(format!("sector size {}", info.sector_size)));
        }
        if info.sectors.checked_mul(SECTOR as u64).is_none() {
            return Err(io(format!("disk size: {} sectors", info.sectors)));
        }
        let mut disk = BlkDisk {
            link,
            vmo: Handle(0),
            id: 0,
            stale: true,
            gone: false,
            sectors: info.sectors,
            read_only: info.read_only,
            target: None,
            generation: info.generation,
        };
        disk.attach_fresh()
            .map_err(|e| (e, format!("attach a memory object: {e:?}")))?;
        Ok(disk)
    }

    /// A normal connection has exclusive access even to a device
    /// that advertises write protection. Downgrade before recovery or
    /// account setup can mistake exclusivity for a writable pool.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn mount_mode(&self, requested: sumi_kurafs::Mode) -> sumi_kurafs::Mode {
        if self.read_only {
            sumi_kurafs::Mode::ReadOnly
        } else {
            requested
        }
    }

    /// The medium generation the driver reported at the open (6K-1b, invariant D17).
    #[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Only an explicit installation launch gives the fixed primary
    /// device a fresh 16-digit serial. Reject a protected disk, missing
    /// ID, malformed padding, old driver or an ambiguous completion.
    /// This performs no sector I/O. GET_ID uses the normal transfer
    /// buffer, so it must run between requests, never mid-transfer.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn bind_install_target(&mut self) -> Result<u64, DiskError> {
        if self.read_only || self.stale || self.gone || self.generation == 0 {
            return Err(DiskError::Gone);
        }
        // Virtio can stop after the serial's terminating NUL. Clear
        // the whole slot so a short reply cannot reuse an old suffix.
        let mut bytes = [0; block::ID_BYTES];
        self.link
            .write(self.vmo, 0, &bytes)
            .map_err(|_| DiskError::Io)?;
        let mut msg = [0; HEADER_LEN + 4];
        block::GetId { id: self.id }
            .encode(&mut msg)
            .map_err(|_| DiskError::Io)?;
        let mut reply = [0; HEADER_LEN];
        let len = self.request(&mut msg, None, &mut reply)?;
        let h = Header::decode(&msg).map_err(|_| DiskError::Io)?;
        if h.txid == 0 || len != HEADER_LEN || Header::decode(&reply) != Ok(h.reply(OK)) {
            return Err(DiskError::Io);
        }
        self.link
            .read(self.vmo, 0, &mut bytes)
            .map_err(|_| DiskError::Io)?;
        let id = install_serial(&bytes).ok_or(DiskError::Gone)?;
        if self.target.is_some_and(|previous| previous != id) {
            self.gone = true;
            return Err(DiskError::Gone);
        }
        self.target = Some(id);
        Ok(id)
    }

    /// One request and its reply's length: a timeout makes the object stale and is `Gone`,
    /// and so is a closed connection (for good); any other failure is `Io`.
    fn request(
        &mut self,
        request: &mut [u8],
        give: Option<Handle>,
        reply: &mut [u8],
    ) -> Result<usize, DiskError> {
        if self.gone {
            return Err(DiskError::Gone);
        }
        match self.link.call(request, give, reply, BLK_REQUEST_NS) {
            Ok(n) => Ok(n),
            Err(Error::TimedOut) => {
                self.stale = true;
                Err(DiskError::Gone)
            }
            Err(Error::PeerClosed) => {
                self.gone = true;
                Err(DiskError::Gone)
            }
            Err(_) => Err(DiskError::Io),
        }
    }

    /// A request answered by a bare status: `Io` unless it is `OK`.
    fn status_request(&mut self, request: &mut [u8]) -> Result<(), DiskError> {
        let mut reply = [0u8; REPLY_MAX];
        let n = self.request(request, None, &mut reply)?;
        match reply_status(reply.get(..n).unwrap_or(&reply))? {
            OK => Ok(()),
            _ => Err(DiskError::Io),
        }
    }

    /// After a timeout (and at the start): detaches the old object (as far as the driver
    /// answers), lets it go, and attaches a fresh one, so a late completion of the request
    /// that timed out lands in an object nothing reads any more.
    fn attach_fresh(&mut self) -> Result<(), DiskError> {
        if !self.stale {
            return Ok(());
        }
        if self.vmo != Handle(0) {
            let mut request = [0u8; REPLY_MAX];
            let n = DetachVmo { id: self.id }
                .encode(&mut request)
                .map_err(|_| DiskError::Io)?;
            // Best effort: a driver that does not answer is found out by the attach below.
            let _ = self.status_request(&mut request[..n]);
            let old = core::mem::replace(&mut self.vmo, Handle(0));
            self.link.close(old);
        }
        let vmo = self
            .link
            .create(BLK_VMO_BYTES as u64)
            .map_err(|_| DiskError::Io)?;
        let mut request = [0u8; HEADER_LEN];
        let n = AttachVmo.encode(&mut request).map_err(|_| DiskError::Io)?;
        let mut reply = [0u8; REPLY_MAX];
        let attached = self
            .request(&mut request[..n], Some(vmo), &mut reply)
            .and_then(|len| {
                let reply = reply.get(..len).unwrap_or(&reply);
                Attached::decode(reply).map_err(|_| DiskError::Io)
            });
        match attached {
            Ok(a) => {
                self.vmo = vmo;
                self.id = a.id;
                self.stale = false;
                Ok(())
            }
            Err(e) => {
                self.link.close(vmo);
                Err(e)
            }
        }
    }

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
    fn io(&mut self, ordinal: u32, first: u64, len: usize) -> Result<(), DiskError> {
        let mut done = 0usize;
        while done < len {
            let n = (len - done).min(IO_BYTES);
            let sector = first
                .checked_add((done / SECTOR) as u64)
                .ok_or(DiskError::OutOfRange)?;
            let io = Io {
                id: self.id,
                offset: done as u64,
                sector,
                count: u32::try_from(n / SECTOR).map_err(|_| DiskError::Io)?,
            };
            let mut request = [0u8; REPLY_MAX];
            let size = io
                .encode(ordinal, &mut request)
                .map_err(|_| DiskError::Io)?;
            self.status_request(request.get_mut(..size).ok_or(DiskError::Io)?)?;
            done += n;
        }
        Ok(())
    }
}

#[cfg(any(test, target_os = "sumi"))]
fn install_serial(bytes: &[u8; block::ID_BYTES]) -> Option<u64> {
    let (hex, padding) = bytes.split_at(16);
    if padding != [0; 4] || !hex.iter().all(|b| matches!(b, b'0'..=b'9'|b'A'..=b'F')) {
        return None;
    }
    let id = u64::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
    (id != 0).then_some(id)
}

impl<L: Link> Disk for BlkDisk<L> {
    /// D17 closes this connection on a reported media change. Recovery
    /// also probes it at the engine's publication boundaries. Never
    /// accept a new geometry or generation on the existing admission.
    fn revalidate(&mut self) -> Result<(), DiskError> {
        let mut request = [0; HEADER_LEN];
        let n = GetInfo.encode(&mut request).map_err(|_| DiskError::Io)?;
        let mut reply = [0; REPLY_MAX];
        let len = self.request(&mut request[..n], None, &mut reply)?;
        let info =
            Info::decode(reply.get(..len).ok_or(DiskError::Io)?).map_err(|_| DiskError::Io)?;
        if info.generation != self.generation
            || info.sectors != self.sectors
            || info.read_only != self.read_only
            || info.sector_size != SECTOR as u32
        {
            self.gone = true;
            return Err(DiskError::Gone);
        }
        #[cfg(any(test, target_os = "sumi"))]
        if self.target.is_some() {
            self.bind_install_target()?;
        }
        Ok(())
    }

    fn size(&self) -> u64 {
        self.sectors.saturating_mul(SECTOR as u64)
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        let mut sector = self.check(off, buf.len())?;
        self.attach_fresh()?;
        for window in buf.chunks_mut(BLK_VMO_BYTES) {
            self.io(block::READ, sector, window.len())?;
            self.link
                .read(self.vmo, 0, window)
                .map_err(|_| DiskError::Io)?;
            sector = sector
                .checked_add((window.len() / SECTOR) as u64)
                .ok_or(DiskError::OutOfRange)?;
        }
        Ok(())
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        let mut sector = self.check(off, buf.len())?;
        self.attach_fresh()?;
        for window in buf.chunks(BLK_VMO_BYTES) {
            self.link
                .write(self.vmo, 0, window)
                .map_err(|_| DiskError::Io)?;
            self.io(block::WRITE, sector, window.len())?;
            sector = sector
                .checked_add((window.len() / SECTOR) as u64)
                .ok_or(DiskError::OutOfRange)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        self.attach_fresh()?;
        let mut request = [0u8; HEADER_LEN];
        let n = Flush.encode(&mut request).map_err(|_| DiskError::Io)?;
        self.status_request(&mut request[..n])
    }
}

impl<L: Link> Drop for BlkDisk<L> {
    fn drop(&mut self) {
        if self.vmo != Handle(0) {
            self.link.close(self.vmo);
        }
    }
}

#[cfg(target_os = "sumi")]
pub use channel::{Channel, open_blk0, open_node};

/// The [`Link`] on Sumi: a connection to a block node (`/dev/blk0`, or the export disk).
#[cfg(target_os = "sumi")]
mod channel {
    use sumi_abi::{Error, Handle, rights};
    use sumi_proto::{NOT_FOUND, Status};
    use sumi_rt::{
        call, clock_get, deadline_after, handle_close, handle_duplicate, ns, vmo_create, vmo_read,
        vmo_write,
    };

    use super::{BlkNode, Link, open_retrying};

    /// A connection to the block driver, closed when dropped.
    pub struct Channel {
        conn: Handle,
    }

    impl Drop for Channel {
        fn drop(&mut self) {
            let _ = handle_close(self.conn);
        }
    }

    impl Link for Channel {
        fn call(
            &mut self,
            request: &mut [u8],
            give: Option<Handle>,
            reply: &mut [u8],
            timeout_ns: u64,
        ) -> Result<usize, Error> {
            let dup = match give {
                Some(vmo) => {
                    vec![handle_duplicate(
                        vmo,
                        rights::READ | rights::WRITE | rights::TRANSFER,
                    )?]
                }
                None => Vec::new(),
            };
            match call(
                self.conn,
                request,
                &dup,
                reply,
                &mut [],
                deadline_after(timeout_ns),
            ) {
                Ok(info) => Ok((info.bytes as usize).min(reply.len())),
                Err(e) => {
                    // Not sent (a timeout comes only after the write): still ours.
                    if e != Error::TimedOut {
                        for &h in &dup {
                            let _ = handle_close(h);
                        }
                    }
                    Err(e)
                }
            }
        }

        fn create(&mut self, bytes: u64) -> Result<Handle, Error> {
            vmo_create(bytes)
        }

        fn read(&mut self, vmo: Handle, off: u64, buf: &mut [u8]) -> Result<(), Error> {
            vmo_read(vmo, off, buf)
        }

        fn write(&mut self, vmo: Handle, off: u64, buf: &[u8]) -> Result<(), Error> {
            vmo_write(vmo, off, buf)
        }

        fn close(&mut self, h: Handle) {
            let _ = handle_close(h);
        }
    }

    /// Opens `/dev/blk0` with `flags` (it is not there yet while `devd` starts the driver, or
    /// `BUSY` while the driver has not seen an earlier connection close), trying again until
    /// `wait_ns` from now, every try's reply waited for until then and no longer
    /// (`BlkNode::System`, as before 6K-1b): the status of the last try once the wait is
    /// over. A normal start asks [`NORMAL_BLK_FLAGS`](super::NORMAL_BLK_FLAGS) (`WRITE`);
    /// rescue mode (6J-4b) asks [`RESCUE_BLK_FLAGS`](super::RESCUE_BLK_FLAGS) (nothing), so the
    /// driver refuses its every write.
    pub fn open_blk0(wait_ns: u64, flags: u32) -> Result<Channel, Status> {
        open_node(BlkNode::System, wait_ns, flags)
    }

    /// Bound retries by the caller's window and apply the node's
    /// reply floor on every attempt, including the last one.
    pub fn open_node(node: BlkNode, retry_ns: u64, flags: u32) -> Result<Channel, Status> {
        let view = ns::root().ok_or(NOT_FOUND)?;
        let path = node.path();
        let opened = open_retrying(
            retry_ns,
            node.reply_floor_ns(),
            clock_get,
            sumi_rt::supervise::sleep,
            |reply_by| ns::open(view, path, flags, reply_by).map(|(conn, _)| Channel { conn }),
        );
        let _ = handle_close(view);
        opened
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::vec::Vec;

    use super::*;

    /// How the fake driver answers.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Answer {
        Yes,
        /// Never: every call times out.
        Never,
        /// The driver is gone.
        Closed,
    }

    /// A fake block driver of 64 sectors: what it was asked, and the objects made and let go.
    struct Fake {
        answer: Answer,
        read_only: bool,
        /// Each call: its ordinal, its timeout, and the object id of a `READ` or `WRITE`.
        calls: Vec<(u32, u64, Option<u32>)>,
        /// The objects made, in order (handle values 1, 2, ...), and those closed.
        made: u64,
        closed: Vec<Handle>,
        /// The ids attached, in order, and the object each was given.
        attached: Vec<(u32, Handle)>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                answer: Answer::Yes,
                read_only: false,
                calls: Vec::new(),
                made: 0,
                closed: Vec::new(),
                attached: Vec::new(),
            }
        }
    }

    /// The fake behind a disk (it is the disk's to own).
    fn fake(disk: &mut BlkDisk<Fake>) -> &mut Fake {
        &mut disk.link
    }

    impl Link for Fake {
        fn call(
            &mut self,
            request: &mut [u8],
            give: Option<Handle>,
            reply: &mut [u8],
            timeout_ns: u64,
        ) -> Result<usize, Error> {
            let header = Header::decode(request).unwrap();
            let id = Io::decode(request).ok().map(|io| io.id);
            self.calls.push((header.ordinal, timeout_ns, id));
            match self.answer {
                Answer::Never => return Err(Error::TimedOut),
                Answer::Closed => return Err(Error::PeerClosed),
                Answer::Yes => {}
            }
            let n = match header.ordinal {
                block::GET_INFO => Info {
                    sectors: 64,
                    sector_size: SECTOR as u32,
                    read_only: self.read_only,
                    generation: 7,
                }
                .encode(reply)
                .unwrap(),
                block::ATTACH_VMO => {
                    let id = 100 + self.attached.len() as u32;
                    self.attached.push((id, give.unwrap()));
                    Attached { id }.encode(reply).unwrap()
                }
                _ => header.reply(OK).encode(reply).unwrap(),
            };
            Ok(n)
        }

        fn create(&mut self, _: u64) -> Result<Handle, Error> {
            self.made += 1;
            Ok(Handle(self.made))
        }

        fn read(&mut self, _: Handle, _: u64, buf: &mut [u8]) -> Result<(), Error> {
            buf.fill(0x5a);
            Ok(())
        }

        fn write(&mut self, _: Handle, _: u64, _: &[u8]) -> Result<(), Error> {
            Ok(())
        }

        fn close(&mut self, h: Handle) {
            self.closed.push(h);
        }
    }

    /// Item 47: a driver that never answers gives `Gone` after `BLK_REQUEST_NS`, and the next
    /// request goes through a fresh object: the old one is detached and let go first, and the
    /// request names the new one's id.
    #[test]
    fn blk_timeout_is_gone() {
        let mut disk = BlkDisk::open(Fake::new()).unwrap();
        assert_eq!(fake(&mut disk).attached, [(100, Handle(1))]);
        let mut buf = [0u8; 1024];
        disk.read(0, &mut buf).unwrap();
        fake(&mut disk).answer = Answer::Never;
        assert_eq!(disk.read(512, &mut buf), Err(DiskError::Gone));
        let last = *fake(&mut disk).calls.last().unwrap();
        assert_eq!(last, (block::READ, BLK_REQUEST_NS, Some(100)));
        // The driver answers again: the next request is on a fresh object.
        let f = fake(&mut disk);
        f.answer = Answer::Yes;
        f.calls.clear();
        disk.read(0, &mut buf).unwrap();
        assert_eq!(buf, [0x5a; 1024]);
        let f = fake(&mut disk);
        let ordinals: Vec<u32> = f.calls.iter().map(|c| c.0).collect();
        assert_eq!(
            ordinals,
            [block::DETACH_VMO, block::ATTACH_VMO, block::READ]
        );
        assert_eq!(f.calls[2].2, Some(f.attached.last().unwrap().0));
        assert_ne!(f.attached.last().unwrap().0, 100);
        assert!(f.closed.contains(&Handle(1)), "{:?}", f.closed);
        assert_eq!(f.attached.last().unwrap().1, Handle(f.made));
        assert!(f.calls.iter().all(|c| c.1 == BLK_REQUEST_NS));
    }

    /// A fake open of a node answered by another process: its reply comes `latency` after the
    /// try starts, so a try whose reply deadline is not that far ahead times out (as `nsd`'s
    /// reply does for a deadline already past); `answers` are the statuses of the tries, then
    /// `Ok`. The clock moves only by the latency and the sleeps.
    struct Nsd {
        now: u64,
        latency: u64,
        answers: Vec<Status>,
        tries: Vec<(u64, u64)>,
    }

    fn try_open(nsd: &RefCell<Nsd>, retry_ns: u64) -> Result<u64, Status> {
        try_open_floor(nsd, retry_ns, BlkNode::Export.reply_floor_ns())
    }

    fn try_open_floor(nsd: &RefCell<Nsd>, retry_ns: u64, floor_ns: u64) -> Result<u64, Status> {
        open_retrying(
            retry_ns,
            floor_ns,
            || nsd.borrow().now,
            |ns| nsd.borrow_mut().now += ns,
            |reply_by| {
                let mut n = nsd.borrow_mut();
                let start = n.now;
                n.tries.push((start, reply_by));
                if reply_by < start.saturating_add(n.latency) {
                    n.now = reply_by.max(start);
                    return Err(sumi_proto::from_error(Error::TimedOut));
                }
                n.now = start + n.latency;
                if n.answers.is_empty() {
                    Ok(n.now)
                } else {
                    Err(n.answers.remove(0))
                }
            },
        )
    }

    fn nsd(latency: u64, answers: &[Status]) -> RefCell<Nsd> {
        RefCell::new(Nsd {
            now: 1_000,
            latency,
            answers: answers.to_vec(),
            tries: Vec::new(),
        })
    }

    /// 6K-1b round 2: an open with no retry window is one try that still waits for its reply,
    /// at least `EXPORT_REPLY_FLOOR_NS` (never a deadline already past, which timed out every probe);
    /// it is not tried again, whatever it answers.
    #[test]
    fn an_open_without_retries_still_waits_for_its_reply() {
        let n = nsd(1_000_000, &[]);
        assert_eq!(try_open(&n, 0), Ok(1_001_000));
        assert_eq!(n.borrow().tries, [(1_000, 1_000 + EXPORT_REPLY_FLOOR_NS)]);
        for status in [NOT_FOUND, UNAVAILABLE, BUSY] {
            let n = nsd(1_000_000, &[status]);
            assert_eq!(try_open(&n, 0), Err(status));
            assert_eq!(n.borrow().tries.len(), 1);
        }
        // A reply slower than `EXPORT_REPLY_FLOOR_NS` times out, once.
        let n = nsd(EXPORT_REPLY_FLOOR_NS + 1, &[]);
        assert_eq!(
            try_open(&n, 0),
            Err(sumi_proto::from_error(Error::TimedOut))
        );
        assert_eq!(n.borrow().tries.len(), 1);
        assert_eq!(EXPORT_REPLY_FLOOR_NS, BLK_REQUEST_NS);
    }

    /// A retry window tries `NOT_FOUND`, `UNAVAILABLE` and `BUSY` again `RETRY_NS` apart until
    /// it is over, each try's reply waited for until the window's end or `EXPORT_REPLY_FLOOR_NS`,
    /// whichever is later; any other refusal ends it at once.
    #[test]
    fn an_open_retries_within_its_window() {
        let window = 2_000_000_000;
        let n = nsd(1_000, &[BUSY, NOT_FOUND, UNAVAILABLE]);
        assert!(try_open(&n, window).is_ok());
        let tries = n.borrow().tries.clone();
        assert_eq!(tries.len(), 4);
        for (start, reply_by) in &tries {
            assert_eq!(
                *reply_by,
                (1_000 + window).max(start + EXPORT_REPLY_FLOOR_NS)
            );
            assert!(*reply_by > *start);
        }
        assert_eq!(tries[1].0 - tries[0].0, 1_000 + RETRY_NS);
        // A window longer than `EXPORT_REPLY_FLOOR_NS`: the first try waits for its reply until the
        // window's end.
        let long = 4 * EXPORT_REPLY_FLOOR_NS;
        let n = nsd(1_000, &[]);
        assert!(try_open(&n, long).is_ok());
        assert_eq!(n.borrow().tries, [(1_000, 1_000 + long)]);
        // Always `BUSY`: tried while a try can still start a `RETRY_NS` sleep before the
        // window ends (starts at 0, 50 ms, 100 ms, 150 ms of a 200 ms window, each try 1 µs),
        // then its status.
        let n = nsd(1_000, &[BUSY; 100]);
        assert_eq!(try_open(&n, 200_000_000), Err(BUSY));
        let starts: Vec<u64> = n.borrow().tries.iter().map(|t| t.0).collect();
        assert_eq!(starts, [1_000, 50_002_000, 100_003_000, 150_004_000]);
        // Another refusal: not tried again.
        let denied = sumi_proto::from_error(Error::AccessDenied);
        let n = nsd(1_000, &[denied]);
        assert_eq!(try_open(&n, window), Err(denied));
        assert_eq!(n.borrow().tries.len(), 1);
    }

    /// 6K-1b choice 11: `/dev/blk0`'s open keeps its shape from before 6K-1b. Every try's
    /// reply deadline is the window's end, a late retry's included (it then gets the little
    /// time left, and times out if `nsd` is slower: old and known, never seen to fail).
    #[test]
    fn the_blk0_open_waits_for_replies_until_the_window_ends() {
        assert_eq!(BlkNode::System.reply_floor_ns(), 0);
        let window = 5_000_000_000;
        let end = 1_000 + window;
        let n = nsd(1_000, &[BUSY; 200]);
        assert_eq!(
            try_open_floor(&n, window, BlkNode::System.reply_floor_ns()),
            Err(BUSY)
        );
        let tries = n.borrow().tries.clone();
        assert_eq!(tries.len(), 100);
        assert!(
            tries.iter().all(|&(_, reply_by)| reply_by == end),
            "{tries:?}"
        );
        // Replies 3 ms away, tries 53 ms apart in a 214 ms window: the fifth try starts 2 ms
        // before the end, and its reply deadline (the end) times it out.
        let n = nsd(3_000_000, &[BUSY; 200]);
        assert_eq!(
            try_open_floor(&n, 214_000_000, BlkNode::System.reply_floor_ns()),
            Err(sumi_proto::from_error(Error::TimedOut))
        );
        let tries = n.borrow().tries.clone();
        assert_eq!(tries.len(), 5);
        assert_eq!(tries[4], (1_000 + 212_000_000, 1_000 + 214_000_000));
        assert!(tries.iter().all(|&(_, r)| r == 1_000 + 214_000_000));
        // A window of 0 is one try whose reply deadline is its start, as before.
        let n = nsd(1_000, &[]);
        assert!(try_open_floor(&n, 0, BlkNode::System.reply_floor_ns()).is_err());
        assert_eq!(n.borrow().tries, [(1_000, 1_000)]);
    }

    /// 6K-1b round 2: a driver that closed the connection or did not answer `GetInfo` is
    /// `Gone` to `open_typed` (as any later request would be), not `Io`.
    #[test]
    fn an_open_on_a_gone_driver_is_gone() {
        for (answer, kind) in [
            (Answer::Closed, DiskError::Gone),
            (Answer::Never, DiskError::Gone),
        ] {
            let mut f = Fake::new();
            f.answer = answer;
            let e = BlkDisk::open_typed(f).err().unwrap();
            assert_eq!(e.0, kind);
        }
        let mut f = Fake::new();
        f.answer = Answer::Closed;
        assert!(BlkDisk::open(f).err().unwrap().starts_with("GetInfo: "));
    }

    /// 6K-1b: the open keeps the medium generation `GetInfo` reported, and reports it.
    #[test]
    fn the_open_keeps_the_generation() {
        let disk = BlkDisk::open(Fake::new()).unwrap();
        assert_eq!(disk.generation(), 7);
        assert_eq!(BlkNode::System.path(), "/dev/blk0");
        assert_eq!(BlkNode::Export.path(), "/dev/blk1");
        assert_eq!(BlkNode::Export.reply_floor_ns(), BLK_REQUEST_NS);
    }

    #[test]
    fn protected_device_cannot_admit_setup_or_a_blank_install() {
        use sumi_kurafs::Mode::{ReadOnly, ReadWrite};
        for read_only in [true, false] {
            let mut disk = BlkDisk::open(Fake {
                read_only,
                ..Fake::new()
            })
            .unwrap();
            assert_eq!(disk.mount_mode(ReadOnly), ReadOnly);
            assert_eq!(
                disk.mount_mode(ReadWrite),
                if read_only { ReadOnly } else { ReadWrite }
            );
            if read_only {
                let sent = disk.link.calls.len();
                assert!(disk.bind_install_target().is_err());
                assert_eq!(disk.link.calls.len(), sent);
            }
        }
    }

    #[test]
    fn revalidation_ends_the_connection_on_media_change() {
        let mut disk = BlkDisk::open(Fake::new()).unwrap();
        assert_eq!(disk.revalidate(), Ok(()));
        disk.generation += 1;
        assert_eq!(disk.revalidate(), Err(DiskError::Gone));
        let sent = fake(&mut disk).calls.len();
        assert_eq!(disk.flush(), Err(DiskError::Gone));
        assert_eq!(fake(&mut disk).calls.len(), sent);
    }

    /// 6J-4b: rescue mode opens `/dev/blk0` with no write flag, so the driver refuses its
    /// every write; a normal start opens it to write. (The opens themselves, `mount.rs`, are
    /// guest-only: they name these constants.)
    #[test]
    fn rescue_opens_blk0_without_write_and_a_normal_start_with_it() {
        assert_eq!(RESCUE_BLK_FLAGS & dir::WRITE_FLAGS, 0);
        assert_ne!(NORMAL_BLK_FLAGS & dir::WRITE, 0);
    }

    /// Item 47: a driver that closed the connection is `Gone`, for good: nothing is asked of
    /// it again.
    #[test]
    fn blk_closed_is_gone() {
        let mut disk = BlkDisk::open(Fake::new()).unwrap();
        fake(&mut disk).answer = Answer::Closed;
        let mut buf = [0u8; 512];
        assert_eq!(disk.read(0, &mut buf), Err(DiskError::Gone));
        assert_eq!(disk.flush(), Err(DiskError::Gone));
        let f = fake(&mut disk);
        let asked = f.calls.len();
        f.answer = Answer::Yes;
        assert_eq!(disk.write(0, &buf), Err(DiskError::Gone));
        assert_eq!(disk.read(0, &mut buf), Err(DiskError::Gone));
        assert_eq!(fake(&mut disk).calls.len(), asked);
    }
}

#[test]
fn blank_target_requires_one_complete_nonzero_launch_identifier() {
    assert_eq!(
        install_serial(b"CAFE000001234567\0\0\0\0"),
        Some(0xCAFE000001234567)
    );
    for id in [
        b"0000000000000000\0\0\0\0",
        b"0123456789ABCDEF\0\0\0A",
        b"0123456789ABCDeF\0\0\0\0",
        b"0123456789ABCDE\0\0\0\0\0",
        &[0xff; 20],
        &[0; 20],
    ] {
        assert_eq!(install_serial(id), None);
    }
}
