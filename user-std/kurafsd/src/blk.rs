//! `/dev/blk0` as a Kura [`Disk`] (stage 2's `kuratest` adapter, moved here; plan item 47).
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
//! one; on Sumi it is [`Channel`].

use sumi_abi::{Error, Handle};
use sumi_kurafs::{Disk, DiskError, SECTOR};
use sumi_proto::block::{self, AttachVmo, Attached, DetachVmo, Flush, GetInfo, Info, Io};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{OK, Status, dir};

/// How a normal start opens `/dev/blk0` (`mount::open_disk_pool`): to write.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub const NORMAL_BLK_FLAGS: u32 = dir::WRITE;
/// How rescue mode opens `/dev/blk0` (6J-4b, `mount::mount_rescue`): with no flag, so the
/// driver refuses its every write (`sumi-blk`: `ACCESS_DENIED` for a client not opened with
/// `WRITE`), below the read-only disk (`rescue::ReadOnlyDisk`).
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub const RESCUE_BLK_FLAGS: u32 = 0;

/// How long one block request may wait for its reply (item 47).
pub const BLK_REQUEST_NS: u64 = 5_000_000_000;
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
}

/// The status of a reply (`Io` if it does not decode).
fn reply_status(reply: &[u8]) -> Result<Status, DiskError> {
    Header::decode(reply)
        .map(|h| h.status)
        .map_err(|_| DiskError::Io)
}

impl<L: Link> BlkDisk<L> {
    /// The disk behind `link`: reads its geometry and attaches a new object. `Err` says why.
    pub fn open(mut link: L) -> Result<BlkDisk<L>, String> {
        let mut request = [0u8; HEADER_LEN];
        let n = GetInfo
            .encode(&mut request)
            .map_err(|_| "encode GetInfo".to_string())?;
        let mut reply = [0u8; REPLY_MAX];
        let len = link
            .call(&mut request[..n], None, &mut reply, BLK_REQUEST_NS)
            .map_err(|e| format!("GetInfo: {e:?}"))?;
        let info = Info::decode(reply.get(..len).unwrap_or(&reply))
            .map_err(|s| format!("GetInfo reply: status {s}"))?;
        if info.sector_size != SECTOR as u32 {
            return Err(format!("sector size {}", info.sector_size));
        }
        if info.sectors.checked_mul(SECTOR as u64).is_none() {
            return Err(format!("disk size: {} sectors", info.sectors));
        }
        let mut disk = BlkDisk {
            link,
            vmo: Handle(0),
            id: 0,
            stale: true,
            gone: false,
            sectors: info.sectors,
        };
        disk.attach_fresh()
            .map_err(|e| format!("attach a memory object: {e:?}"))?;
        Ok(disk)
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

impl<L: Link> Disk for BlkDisk<L> {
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
pub use channel::{Channel, open_blk0};

/// The [`Link`] on Sumi: a connection to `/dev/blk0`.
#[cfg(target_os = "sumi")]
mod channel {
    use sumi_abi::{Error, Handle, rights};
    use sumi_proto::{BUSY, NOT_FOUND, Status, UNAVAILABLE};
    use sumi_rt::{
        call, clock_get, deadline_after, handle_close, handle_duplicate, ns, vmo_create, vmo_read,
        vmo_write,
    };

    use super::Link;

    /// How long between tries while `/dev/blk0` is not there or `BUSY`.
    const RETRY_NS: u64 = 50_000_000;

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
    /// `BUSY` while the driver has not seen an earlier connection close), until `wait_ns` from
    /// now: the status of the last try once the wait is over. A normal start asks
    /// [`NORMAL_BLK_FLAGS`](super::NORMAL_BLK_FLAGS) (`WRITE`); rescue mode (6J-4b) asks
    /// [`RESCUE_BLK_FLAGS`](super::RESCUE_BLK_FLAGS) (nothing), so the driver refuses its every
    /// write.
    pub fn open_blk0(wait_ns: u64, flags: u32) -> Result<Channel, Status> {
        let end = deadline_after(wait_ns);
        let view = ns::root().ok_or(NOT_FOUND)?;
        let opened = loop {
            match ns::open(view, "/dev/blk0", flags, end) {
                Ok((conn, _)) => break Ok(Channel { conn }),
                Err(s)
                    if (s == NOT_FOUND || s == UNAVAILABLE || s == BUSY)
                        && clock_get().saturating_add(RETRY_NS) < end =>
                {
                    sumi_rt::supervise::sleep(RETRY_NS)
                }
                Err(s) => break Err(s),
            }
        };
        let _ = handle_close(view);
        opened
    }
}

#[cfg(test)]
mod tests {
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
                    read_only: false,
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
