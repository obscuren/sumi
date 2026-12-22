//! What a block driver decides above its device (spec §13.5), host-tested here so that the
//! `virtio-blk` driver keeps only system calls:
//! - **Connections** ([`Blk::open`], [`Blk::closed`]): `NODE` on `outgoing` makes the node
//!   connection `devd` binds at `/dev/blk0`; an empty-path open on it makes a client. At
//!   most [`BLK_MAX_CLIENTS`] clients, `OnOpen { BUSY }` beyond (a closed client counts until
//!   its requests in flight are done).
//! - **Exclusive opens** (KuraFS 6J-5; recovery contract "Entry and trust"): the disk is held
//!   by one writer alone or by a set of readers, never both. A client opened with `WRITE` is
//!   admitted only when there is no other client, and while it is there (open, or closed with
//!   requests still in flight) every other open is `BUSY`. So a reader that is admitted
//!   proves that no writer is left. For a recovery rescan the previous
//!   service was a reader too. `init` asks [`block::CheckIdle`] on a fresh
//!   read-only connection to confirm every old client has drained. The
//!   check performs no device I/O and acquires no write permission.
//! - **Requests** ([`Blk::request`]): `GetInfo`, `AttachVmo` (pinned through the driver's
//!   `pin`, at most [`MAX_ATTACHED`] per client), `DetachVmo`, `Read`, `Write` and `Flush`.
//!   Sector requests require aligned offsets, valid ranges and at most
//!   [`MAX_SECTORS_PER_IO`] sectors. [`block::GetId`] reads the serial into the
//!   first 20 bytes of an attachment under the same [`MAX_IN_FLIGHT`] limit.
//! - **The device** ([`Blk::pump`], [`Blk::complete`]): requests wait in a FIFO in arrival
//!   order and go to the device as descriptors free up. One request is a header descriptor, a
//!   data descriptor per page of the client's object range, and a status descriptor; headers
//!   and status bytes live in a driver-owned page. Replies come in completion order.
//! - **Releases** ([`Release`]): what the driver closes, or unpins and closes. An object is
//!   unpinned when it is detached (or its client's connection closes) and the requests in
//!   flight that use it have completed, never before: the device may still write into it.
//!
//! - **The medium** (KuraFS 6K-1; invariant D17): [`Blk::generation`], which `GetInfo`
//!   reports, starts at the clock reading the driver gives it at bring-up
//!   ([`Blk::set_generation`]). A driver started with [`END_ON_CHANGE`] (only the export
//!   disk's, `drivers.conf`) watches the device's configuration and, on a change (virtio-blk's
//!   only signal about its medium: `block_resize` in QEMU), calls [`Blk::medium_changed`]:
//!   the generation moves on ([`next_generation`]) and every client ends as if it had closed
//!   (its waiting requests dropped, never sent to the new medium), so a connection only ever
//!   sees one medium generation. A driver without it (the system disk's) never moves it.
//!
//! The device is untrusted (carried item 1): the used length it reports is clamped to the
//! chain's writable length, and a request it reports short is an `IO` error; a used entry
//! that names no request in flight is skipped by the queue (`sumi-virtio`).
//!
//! Nothing here panics on any input (messages, used rings or status bytes): every index is
//! checked or bounded by construction, and the FIFO is bounded by the clients' in-flight caps
//! (at most [`BLK_MAX_CLIENTS`] × [`MAX_IN_FLIGHT`]).
#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec;
use alloc::vec::Vec;
use core::marker::PhantomData;

use sumi_abi::Error;
use sumi_proto::block::{
    self, AttachVmo, Attached, DetachVmo, Flush, GetInfo, Info, Io, MAX_SECTORS_PER_IO,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{
    BAD_MESSAGE, BUSY, IO, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, dir, from_error, kind,
};
use sumi_virtio::F_VERSION_1;
use sumi_virtio::queue::{Buf, PAGE, SplitQueue};

/// The most clients a disk serves at once.
pub const BLK_MAX_CLIENTS: usize = 8;
/// The most requests one client has in flight (replied to or not yet); more is `ShouldWait`.
pub const MAX_IN_FLIGHT: usize = 16;
/// The most objects one client has attached (detached ones count until they are unpinned);
/// more is `NoMemory`.
pub const MAX_ATTACHED: usize = 8;
/// The largest object a client may attach (the driver pins at most this many bytes' pages).
pub const MAX_OBJECT_BYTES: u64 = 4 << 20;
/// A sector.
pub const SECTOR: u64 = 512;
/// The queue size the driver asks for (fewer if the device offers fewer).
pub const QUEUE_SIZE: u16 = 64;
/// The node a block driver publishes.
pub const NODE: &str = "blk";

/// The argument that makes a block driver end its clients on a medium change (KuraFS 6K-1):
/// only the export disk's driver takes it (`user/conf/drivers.conf`), so the system disk's
/// clients behave as before.
pub const END_ON_CHANGE: &str = "end-on-change";

/// A block driver's arguments after its own name: whether it ends its clients on a medium
/// change ([`END_ON_CHANGE`] alone), or `None` for anything else (the driver refuses to start).
pub fn end_on_change(args: &[&[u8]]) -> Option<bool> {
    match args {
        [] => Some(false),
        [a] if *a == END_ON_CHANGE.as_bytes() => Some(true),
        _ => None,
    }
}

/// The generation after a medium change seen at `now_ns` (the driver's monotonic clock): the
/// clock, or one more than `previous` when the clock has not moved past it. So generations only
/// grow, and a restarted driver, which starts from the clock, never repeats an earlier one.
pub fn next_generation(previous: u64, now_ns: u64) -> u64 {
    previous.saturating_add(1).max(now_ns)
}

/// virtio-blk feature bits: the disk is read-only; it has a `FLUSH` command.
pub const F_RO: u64 = 1 << 5;
pub const F_FLUSH: u64 = 1 << 9;

/// virtio-blk request types and status values (virtio 1.x §5.2.6).
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;
const S_OK: u8 = 0;
const S_UNSUPP: u8 = 2;
/// A status byte's value before the device writes it: a request the device reports done
/// without writing its status is an `IO` error.
const S_UNSET: u8 = 0xFF;

/// Where a request header (16 bytes: type, reserved, sector) and a status byte live in the
/// header page: slot `s`'s header at `16 s`, its status at `STATUS_AT + s`.
const HEADER_BYTES: usize = 16;
const STATUS_AT: usize = 2048;
/// The most slots the header page holds (the largest queue).
const MAX_SLOTS: usize = sumi_virtio::queue::MAX_SIZE as usize;

/// The most data descriptors one request has: 64 KiB starting anywhere 512-aligned spans 17
/// pages.
const MAX_SEGMENTS: usize = 17;
/// The most descriptors one request has: header, data, status.
pub const MAX_CHAIN: usize = MAX_SEGMENTS + 2;

/// The features a driver accepts of `offered`: [`F_VERSION_1`] (without it, `None`: the
/// device is not modern), and [`F_FLUSH`] and [`F_RO`] when offered.
pub fn negotiate(offered: u64) -> Option<u64> {
    (offered & F_VERSION_1 != 0).then_some(offered & (F_VERSION_1 | F_FLUSH | F_RO))
}

/// The disk: its size in sectors and the negotiated features that matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disk {
    pub sectors: u64,
    pub read_only: bool,
    /// The device has a write cache that `FLUSH` empties; without it, writes go through and a
    /// `Flush` is done at once.
    pub flush: bool,
}

impl Disk {
    /// The disk of `capacity` sectors with the negotiated `features`.
    pub fn new(capacity: u64, features: u64) -> Disk {
        Disk {
            sectors: capacity,
            read_only: features & F_RO != 0,
            flush: features & F_FLUSH != 0,
        }
    }
}

/// An object the driver lets go of.
#[derive(Debug, PartialEq, Eq)]
pub enum Release<T> {
    /// Never pinned (an attach that failed, a handle no message wanted): close it.
    Close(T),
    /// Pinned and no longer used by the device: unpin it, then close it.
    Unpin(T),
}

/// A reply to write on connection `conn`.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    pub conn: u64,
    pub bytes: Vec<u8>,
}

/// What a connection the driver accepted is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Conn {
    /// The node connection (`NODE` on `outgoing`): an empty-path open on it makes a client.
    Node,
    /// A client: speaks the block protocol.
    Client,
}

/// An attached object: the client's handle (`T`), its pages' physical addresses, whether it
/// was detached, and how many requests in flight use it.
#[derive(Debug)]
struct Attachment<T> {
    obj: T,
    pages: Vec<u64>,
    detached: bool,
    in_flight: usize,
}

impl<T> Attachment<T> {
    fn bytes(&self) -> u64 {
        // At most MAX_OBJECT_BYTES / PAGE pages in practice; never overflows for any Vec.
        self.pages.len() as u64 * PAGE as u64
    }
}

/// A client, open or closed with requests still in flight.
#[derive(Debug)]
struct Client<T> {
    open: bool,
    /// Opened with `dir::WRITE`: may send `WRITE`.
    writable: bool,
    attached: BTreeMap<u32, Attachment<T>>,
    next_id: u32,
    in_flight: usize,
}

/// What a request does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Read,
    Write,
    Flush,
    /// Like Read, but returns the device serial instead of a sector.
    Identify,
}

/// A checked request, waiting in the FIFO or in the device. `id`, `offset`, `sector` and
/// `count` are 0 for a flush.
#[derive(Clone, Copy, Debug)]
struct Req {
    conn: u64,
    header: Header,
    op: Op,
    id: u32,
    offset: u64,
    sector: u64,
    count: u32,
}

impl Req {
    /// How many bytes the device writes into the chain: the data of a read, and the status.
    fn writable(&self) -> u32 {
        match self.op {
            // count <= MAX_SECTORS_PER_IO: at most 65 537.
            Op::Read => self.count * SECTOR as u32 + 1,
            Op::Identify => block::ID_BYTES as u32 + 1,
            Op::Write | Op::Flush => 1,
        }
    }

    /// How many data descriptors it needs: one per page of the object range.
    fn segments(&self) -> u64 {
        match self.op {
            Op::Flush => 0,
            Op::Identify => 1,
            Op::Read | Op::Write => {
                let bytes = u64::from(self.count) * SECTOR;
                (self.offset % PAGE as u64 + bytes).div_ceil(PAGE as u64)
            }
        }
    }
}

/// The driver's page of request headers and status bytes, reached by the device at `phys`.
struct Headers<'a> {
    page: *mut u8,
    phys: u64,
    _mem: PhantomData<&'a mut [u8; PAGE]>,
}

impl Headers<'_> {
    /// Writes slot `slot`'s header and marks its status unwritten. `slot < MAX_SLOTS`.
    fn set(&mut self, slot: usize, kind: u32, sector: u64) {
        let at = HEADER_BYTES * slot;
        // SAFETY: `page` is the 4096-byte page borrowed for 'a (aligned: a mapped page, or a
        // test's 4096-aligned one); `slot < MAX_SLOTS` (128), so the header (16 bytes at 16 ×
        // slot, below 2048) and the status byte (2048 + slot) lie inside it, each aligned for
        // its type. Volatile: the device reads the headers and writes the status by DMA.
        unsafe {
            self.page.add(at).cast::<u32>().write_volatile(kind);
            self.page.add(at + 4).cast::<u32>().write_volatile(0);
            self.page.add(at + 8).cast::<u64>().write_volatile(sector);
            self.page.add(STATUS_AT + slot).write_volatile(S_UNSET);
        }
    }

    /// Slot `slot`'s status byte, as the device left it. `slot < MAX_SLOTS`.
    fn status(&self, slot: usize) -> u8 {
        // SAFETY: as in `set`.
        unsafe { self.page.add(STATUS_AT + slot).read_volatile() }
    }

    fn header_phys(&self, slot: usize) -> u64 {
        self.phys + (HEADER_BYTES * slot) as u64
    }

    fn status_phys(&self, slot: usize) -> u64 {
        self.phys + (STATUS_AT + slot) as u64
    }
}

/// A block driver's state above its device (see the module docs). `T` is an attached object
/// (the driver's handle to the client's memory object).
pub struct Blk<'a, T> {
    disk: Disk,
    queue: SplitQueue<'a>,
    headers: Headers<'a>,
    /// Header slots not in use.
    free_slots: Vec<usize>,
    /// Per descriptor head in the device: its header slot and request.
    in_device: Vec<Option<(usize, Req)>>,
    /// Requests waiting for room in the queue, in arrival order.
    fifo: VecDeque<Req>,
    conns: BTreeMap<u64, Conn>,
    /// Per client connection key, open or closing.
    clients: BTreeMap<u64, Client<T>>,
    /// The medium generation `GetInfo` reports (module docs).
    generation: u64,
}

impl<'a, T> Blk<'a, T> {
    /// A driver for `disk` over `queue` (set up in the device), with its request headers in
    /// `headers`, which the device reaches at `headers_phys`.
    pub fn new(
        disk: Disk,
        queue: SplitQueue<'a>,
        headers: &'a mut [u8; PAGE],
        headers_phys: u64,
    ) -> Blk<'a, T> {
        let slots = usize::from(queue.size()).min(MAX_SLOTS);
        headers.fill(0);
        Blk {
            disk,
            headers: Headers {
                page: headers.as_mut_ptr(),
                phys: headers_phys,
                _mem: PhantomData,
            },
            free_slots: (0..slots).rev().collect(),
            in_device: (0..queue.size()).map(|_| None).collect(),
            queue,
            fifo: VecDeque::with_capacity(BLK_MAX_CLIENTS * MAX_IN_FLIGHT),
            conns: BTreeMap::new(),
            clients: BTreeMap::new(),
            generation: 0,
        }
    }

    pub fn disk(&self) -> Disk {
        self.disk
    }

    /// The medium generation `GetInfo` reports (module docs).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Sets the generation at bring-up: the driver's monotonic clock then.
    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }

    /// The device reported a configuration change at `now_ns` (KuraFS 6K-1; only a driver
    /// started with [`END_ON_CHANGE`] calls this): `disk` is what it is now. The generation
    /// moves on ([`next_generation`]), and every client ends as [`Blk::closed`] ends it: its
    /// waiting requests are dropped (they never reach the new medium), its objects are
    /// released once the requests already in the device complete, and a writer still holds
    /// the disk until then. The clients' connection keys, for the driver to close.
    pub fn medium_changed(
        &mut self,
        disk: Disk,
        now_ns: u64,
        release: &mut Vec<Release<T>>,
    ) -> Vec<u64> {
        self.disk = disk;
        self.generation = next_generation(self.generation, now_ns);
        let ended: Vec<u64> = self
            .conns
            .iter()
            .filter(|&(_, c)| *c == Conn::Client)
            .map(|(&k, _)| k)
            .collect();
        for &conn in &ended {
            self.closed(conn, release);
        }
        ended
    }

    /// The queue's size, as the driver writes it to `queue_size`.
    pub fn queue_size(&self) -> u16 {
        self.queue.size()
    }

    /// The queue's ring addresses: descriptors, available ring, used ring.
    pub fn queue_phys(&self) -> (u64, u64, u64) {
        (
            self.queue.desc_phys(),
            self.queue.avail_phys(),
            self.queue.used_phys(),
        )
    }

    /// How many clients there are (closing ones included).
    pub fn clients(&self) -> usize {
        self.clients.len()
    }

    /// Whether a writer holds the disk: a client opened with `dir::WRITE`, open or closed
    /// with requests still in flight. Then it is the only client ([`Blk::open`]).
    pub fn writer(&self) -> bool {
        self.clients.values().any(|c| c.writable)
    }

    /// How many requests are waiting for the queue, and how many are in the device.
    pub fn pending(&self) -> (usize, usize) {
        (
            self.fifo.len(),
            self.in_device.iter().filter(|r| r.is_some()).count(),
        )
    }

    /// Decides an open of `path` with `flags` that would be connection `conn`, which arrived
    /// on `outgoing` (`from` `None`) or on connection `from`: the kind to answer, or the
    /// status to refuse with.
    /// - On `outgoing` the path names the node ([`NODE`]); on a node connection it is empty
    ///   (`nsd` forwards `/dev/blk0` as `""`). Else `NOT_FOUND`; `UNSUPPORTED` on a client;
    ///   `UNAVAILABLE` on a connection it does not know.
    /// - `NODE` makes a node connection, and only on `outgoing` (`ACCESS_DENIED` elsewhere;
    ///   the serving helper's admission refuses it first).
    /// - Otherwise the open makes a client: `BUSY` while there are [`BLK_MAX_CLIENTS`]. The
    ///   client may write only if `flags` has `dir::WRITE`.
    /// - A writer is exclusive (see the module docs): an open with `dir::WRITE` is `BUSY`
    ///   while any client is there, and any open is `BUSY` while a writer is there, closing
    ///   ones with requests in flight included.
    pub fn open(
        &mut self,
        from: Option<u64>,
        conn: u64,
        path: &str,
        flags: u32,
    ) -> Result<u32, Status> {
        match from {
            None if path == NODE => {}
            None => return Err(NOT_FOUND),
            Some(from) => match self.conns.get(&from) {
                Some(Conn::Node) if path.is_empty() => {}
                Some(Conn::Node) => return Err(NOT_FOUND),
                Some(Conn::Client) => return Err(UNSUPPORTED),
                None => return Err(UNAVAILABLE),
            },
        }
        if flags & dir::NODE != 0 {
            if from.is_some() {
                return Err(from_error(Error::AccessDenied));
            }
            self.conns.insert(conn, Conn::Node);
            return Ok(kind::SERVICE);
        }
        if self.clients.len() >= BLK_MAX_CLIENTS {
            return Err(BUSY);
        }
        let writable = flags & dir::WRITE != 0;
        if (writable && !self.clients.is_empty()) || self.writer() {
            return Err(BUSY);
        }
        self.conns.insert(conn, Conn::Client);
        self.clients.insert(
            conn,
            Client {
                open: true,
                writable,
                attached: BTreeMap::new(),
                next_id: 1,
                in_flight: 0,
            },
        );
        Ok(kind::SERVICE)
    }

    /// Connection `conn` is gone. A client's requests still waiting for the queue are dropped
    /// (nobody waits for their replies); its objects are released once the requests in the
    /// device that use them complete ([`Blk::complete`]), the rest at once, into `release`.
    pub fn closed(&mut self, conn: u64, release: &mut Vec<Release<T>>) {
        if self.conns.remove(&conn) != Some(Conn::Client) {
            return;
        }
        let Some(client) = self.clients.get_mut(&conn) else {
            return;
        };
        client.open = false;
        self.fifo.retain(|req| {
            if req.conn != conn {
                return true;
            }
            client.in_flight = client.in_flight.saturating_sub(1);
            if let Some(a) = client.attached.get_mut(&req.id) {
                a.in_flight = a.in_flight.saturating_sub(1);
            }
            false
        });
        for a in client.attached.values_mut() {
            a.detached = true;
        }
        self.reap(conn, release);
    }

    /// Releases client `conn`'s detached objects that no request in flight uses, and forgets
    /// a closed client with nothing left.
    fn reap(&mut self, conn: u64, release: &mut Vec<Release<T>>) {
        let Some(client) = self.clients.get_mut(&conn) else {
            return;
        };
        let done = client
            .attached
            .extract_if(.., |_, a| a.detached && a.in_flight == 0);
        release.extend(done.map(|(_, a)| Release::Unpin(a.obj)));
        if !client.open && client.in_flight == 0 && client.attached.is_empty() {
            self.clients.remove(&conn);
        }
    }

    /// Handles the message `msg` with `handles` on connection `conn`: the reply to write now,
    /// if any (a read, write or flush that went to the device is answered by
    /// [`Blk::complete`]). An undecodable header gets no reply. Every handle not kept ends in
    /// `release`. `pin` pins an `AttachVmo`'s object, giving its pages' physical addresses (at
    /// most [`MAX_OBJECT_BYTES`] of them: the driver refuses larger objects).
    pub fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        handles: Vec<T>,
        pin: impl FnOnce(&T) -> Result<Vec<u64>, Status>,
        release: &mut Vec<Release<T>>,
    ) -> Option<Vec<u8>> {
        let Ok(header) = Header::decode(msg) else {
            release.extend(handles.into_iter().map(Release::Close));
            return None;
        };
        let status = |s: Status| Some(status_reply(&header, s));
        if self.conns.get(&conn) != Some(&Conn::Client) {
            release.extend(handles.into_iter().map(Release::Close));
            return status(UNSUPPORTED);
        }
        if header.ordinal == block::ATTACH_VMO {
            let decoded = AttachVmo::decode(msg);
            let mut handles = handles;
            let obj = match (decoded, handles.len()) {
                (Ok(_), 1) => handles.pop(),
                _ => None,
            };
            let Some(obj) = obj else {
                release.extend(handles.into_iter().map(Release::Close));
                return status(BAD_MESSAGE);
            };
            return match self.attach(conn, obj, pin) {
                Ok(id) => Some(encode(&header, |b| Attached { id }.encode(b))),
                Err((s, obj)) => {
                    release.push(Release::Close(obj));
                    status(s)
                }
            };
        }
        // No other message carries handles.
        if !handles.is_empty() {
            release.extend(handles.into_iter().map(Release::Close));
            return status(BAD_MESSAGE);
        }
        match header.ordinal {
            block::CHECK_IDLE => {
                if header.txid == 0 || header.status != OK || block::CheckIdle::decode(msg).is_err()
                {
                    return status(BAD_MESSAGE);
                }
                // Closing clients remain in this table until the last
                // completion. A reader open by itself proves much less.
                let idle = self.clients.len() == 1
                    && self.clients.get(&conn).is_some_and(|c| {
                        c.open && !c.writable && c.in_flight == 0 && c.attached.is_empty()
                    });
                status(if idle { OK } else { BUSY })
            }
            block::GET_ID => match block::GetId::decode(msg) {
                Ok(q) => self.submit_id(conn, header, q.id).and_then(status),
                Err(s) => status(s),
            },
            block::GET_INFO => match GetInfo::decode(msg) {
                Ok(_) => {
                    let info = Info {
                        sectors: self.disk.sectors,
                        sector_size: SECTOR as u32,
                        read_only: self.disk.read_only,
                        generation: self.generation,
                    };
                    Some(encode(&header, |b| info.encode(b)))
                }
                Err(s) => status(s),
            },
            block::DETACH_VMO => match DetachVmo::decode(msg) {
                Ok(d) => status(self.detach(conn, d.id, release)),
                Err(s) => status(s),
            },
            block::READ | block::WRITE => match Io::decode(msg) {
                Ok(io) => self.submit_io(conn, header, io).and_then(status),
                Err(s) => status(s),
            },
            block::FLUSH => match Flush::decode(msg) {
                Ok(_) => self.submit_flush(conn, header).and_then(status),
                Err(s) => status(s),
            },
            _ => status(UNSUPPORTED),
        }
    }

    /// Attaches `obj` for client `conn` (pinned by `pin`): its id, or the status and `obj`
    /// back. `NoMemory` past [`MAX_ATTACHED`]; `pin`'s status if it fails.
    fn attach(
        &mut self,
        conn: u64,
        obj: T,
        pin: impl FnOnce(&T) -> Result<Vec<u64>, Status>,
    ) -> Result<u32, (Status, T)> {
        let Some(client) = self.clients.get_mut(&conn) else {
            return Err((UNSUPPORTED, obj));
        };
        if client.attached.len() >= MAX_ATTACHED {
            return Err((from_error(Error::NoMemory), obj));
        }
        let pages = match pin(&obj) {
            Ok(p) => p,
            Err(s) => return Err((s, obj)),
        };
        // At most MAX_ATTACHED ids are in use, so this finds a free one within 9 steps.
        let mut id = client.next_id;
        while id == 0 || client.attached.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        client.next_id = id.wrapping_add(1);
        client.attached.insert(
            id,
            Attachment {
                obj,
                pages,
                detached: false,
                in_flight: 0,
            },
        );
        Ok(id)
    }

    /// Detaches client `conn`'s object `id`: no new request may use it, and it is released
    /// once the requests in flight that use it complete (at once if none does). `Invalid` if
    /// there is no such object (or it was detached already).
    fn detach(&mut self, conn: u64, id: u32, release: &mut Vec<Release<T>>) -> Status {
        let attachment = self
            .clients
            .get_mut(&conn)
            .and_then(|c| c.attached.get_mut(&id))
            .filter(|a| !a.detached);
        let Some(a) = attachment else {
            return from_error(Error::Invalid);
        };
        a.detached = true;
        self.reap(conn, release);
        OK
    }

    /// Checks a client's request against its in-flight cap: the client, or the status.
    fn may_submit(&mut self, conn: u64) -> Result<&mut Client<T>, Status> {
        let client = self.clients.get_mut(&conn).ok_or(UNSUPPORTED)?;
        if client.in_flight >= MAX_IN_FLIGHT {
            return Err(from_error(Error::ShouldWait));
        }
        Ok(client)
    }

    /// Checks and queues a `Read` or `Write`: `None` if it waits for the device, or the status
    /// to answer at once.
    /// - `ShouldWait` with [`MAX_IN_FLIGHT`] requests in flight.
    /// - `Invalid`: 0 or more than [`MAX_SECTORS_PER_IO`] sectors; an object not attached;
    ///   an `offset` not a multiple of 512, or `offset + count × 512` past the object; sectors
    ///   past the disk.
    /// - `AccessDenied`: a write to a read-only disk, or from a client not opened with
    ///   `dir::WRITE`.
    /// - `IO`: a request whose chain cannot fit the device's queue even when it is empty (a
    ///   device that offered a tiny queue).
    fn submit_io(&mut self, conn: u64, header: Header, io: Io) -> Option<Status> {
        let op = if header.ordinal == block::WRITE {
            Op::Write
        } else {
            Op::Read
        };
        let invalid = from_error(Error::Invalid);
        let (disk, queue_size) = (self.disk, self.queue.size());
        let client = match self.may_submit(conn) {
            Ok(c) => c,
            Err(s) => return Some(s),
        };
        if io.count == 0 || io.count > MAX_SECTORS_PER_IO {
            return Some(invalid);
        }
        let Some(a) = client.attached.get_mut(&io.id).filter(|a| !a.detached) else {
            return Some(invalid);
        };
        let bytes = u64::from(io.count) * SECTOR;
        let inside = io.offset.checked_add(bytes).is_some_and(|e| e <= a.bytes());
        let on_disk = io
            .sector
            .checked_add(u64::from(io.count))
            .is_some_and(|e| e <= disk.sectors);
        if !io.offset.is_multiple_of(SECTOR) || !inside || !on_disk {
            return Some(invalid);
        }
        if op == Op::Write && (disk.read_only || !client.writable) {
            return Some(from_error(Error::AccessDenied));
        }
        let req = Req {
            conn,
            header,
            op,
            id: io.id,
            offset: io.offset,
            sector: io.sector,
            count: io.count,
        };
        if req.segments() + 2 > u64::from(queue_size) {
            return Some(IO);
        }
        a.in_flight += 1;
        client.in_flight += 1;
        self.fifo.push_back(req);
        None
    }

    /// Reissue GET_ID on every admission. A cached serial could outlive
    /// the device being confirmed. A read-only client can inspect it.
    /// Charge the same in-flight references as a sector request so
    /// detach, close and a pending exclusive open all wait for DMA.
    fn submit_id(&mut self, conn: u64, header: Header, id: u32) -> Option<Status> {
        if self.queue.size() < 3 {
            return Some(IO);
        }
        let client = match self.may_submit(conn) {
            Ok(c) => c,
            Err(s) => return Some(s),
        };
        let Some(a) = client
            .attached
            .get_mut(&id)
            .filter(|a| !a.detached && !a.pages.is_empty())
        else {
            return Some(from_error(Error::Invalid));
        };
        a.in_flight += 1;
        client.in_flight += 1;
        self.fifo.push_back(Req {
            conn,
            header,
            op: Op::Identify,
            id,
            offset: 0,
            sector: 0,
            count: 0,
        });
        None
    }

    /// Checks and queues a `Flush`: `None` if it waits for the device, or the status to answer
    /// at once (`OK` on a disk without a write cache).
    fn submit_flush(&mut self, conn: u64, header: Header) -> Option<Status> {
        let (flush, queue_size) = (self.disk.flush, self.queue.size());
        let client = match self.may_submit(conn) {
            Ok(c) => c,
            Err(s) => return Some(s),
        };
        if !flush {
            return Some(OK);
        }
        if queue_size < 2 {
            return Some(IO);
        }
        client.in_flight += 1;
        self.fifo.push_back(Req {
            conn,
            header,
            op: Op::Flush,
            id: 0,
            offset: 0,
            sector: 0,
            count: 0,
        });
        None
    }

    /// Moves waiting requests to the device, oldest first, while their chains fit the queue,
    /// and publishes them. Whether it published any (then the driver notifies the device).
    /// `replies` and `release` take what a request that cannot be sent leaves (none can: see
    /// below).
    pub fn pump(&mut self, replies: &mut Vec<Reply>, release: &mut Vec<Release<T>>) -> bool {
        let mut added = false;
        while let Some(&req) = self.fifo.front() {
            let Some(&slot) = self.free_slots.last() else {
                break;
            };
            let mut chain = [Buf {
                addr: 0,
                len: 0,
                write: false,
            }; MAX_CHAIN];
            let Some(n) = self.chain(&req, slot, &mut chain) else {
                // Cannot happen: the request's object stays attached while it is in flight,
                // and its range was checked. Answered as a device error rather than kept.
                self.fifo.pop_front();
                self.finish(req, IO, replies, release);
                continue;
            };
            let kind = match req.op {
                Op::Read => T_IN,
                Op::Write => T_OUT,
                Op::Flush => T_FLUSH,
                Op::Identify => T_GET_ID,
            };
            self.headers.set(slot, kind, req.sector);
            let Some(head) = self.queue.add(&chain[..n]) else {
                break;
            };
            // Cannot fail: `in_device` has the queue's size of entries and a head is below it.
            // Were it to, the chain would sit in the queue untracked and its header slot be
            // reused; debug builds stop here instead.
            let Some(entry) = self.in_device.get_mut(usize::from(head)) else {
                debug_assert!(
                    false,
                    "head {head} past in_device's {}",
                    self.in_device.len()
                );
                break;
            };
            *entry = Some((slot, req));
            self.free_slots.pop();
            self.fifo.pop_front();
            added = true;
        }
        if added {
            self.queue.publish();
        }
        added
    }

    /// Writes request `req`'s chain, with header slot `slot`, into `chain`: its length, or
    /// `None` if its object or a page of its range is missing.
    fn chain(&self, req: &Req, slot: usize, chain: &mut [Buf; MAX_CHAIN]) -> Option<usize> {
        chain[0] = Buf {
            addr: self.headers.header_phys(slot),
            len: HEADER_BYTES as u32,
            write: false,
        };
        let mut n = 1;
        if req.op != Op::Flush {
            let a = self.clients.get(&req.conn)?.attached.get(&req.id)?;
            let mut at = req.offset;
            let end = if req.op == Op::Identify {
                block::ID_BYTES as u64
            } else {
                req.offset.checked_add(u64::from(req.count) * SECTOR)?
            };
            while at < end {
                let page = *a.pages.get(usize::try_from(at / PAGE as u64).ok()?)?;
                let within = at % PAGE as u64;
                let len = (PAGE as u64 - within).min(end - at);
                *chain.get_mut(n)? = Buf {
                    addr: page.checked_add(within)?,
                    // At most a page.
                    len: len as u32,
                    write: matches!(req.op, Op::Read | Op::Identify),
                };
                n += 1;
                at += len;
            }
        }
        *chain.get_mut(n)? = Buf {
            addr: self.headers.status_phys(slot),
            len: 1,
            write: true,
        };
        Some(n + 1)
    }

    /// Takes every request the device finished: their replies (for clients still connected)
    /// into `replies`, in completion order, and the objects no longer in use into `release`.
    /// The driver then calls [`Blk::pump`]: descriptors are free again.
    ///
    /// Bounded: each request completes once, so at most a queue's worth of entries count; a
    /// used entry naming no request in flight is skipped by the queue, which looks at no more
    /// than the queue's size of them per call. A device that writes that many bogus entries
    /// ahead of a real one delays the real one to the next interrupt (only a misbehaving
    /// device can).
    pub fn complete(&mut self, replies: &mut Vec<Reply>, release: &mut Vec<Release<T>>) {
        while let Some((head, len)) = self.queue.take_used() {
            let Some((slot, req)) = self
                .in_device
                .get_mut(usize::from(head))
                .and_then(Option::take)
            else {
                continue;
            };
            let status = self.outcome(slot, &req, len);
            self.free_slots.push(slot);
            self.finish(req, status, replies, release);
        }
    }

    /// The status of request `req`, done in header slot `slot` with `len` bytes written by the
    /// device's account. The account is untrusted: clamped to what the chain can take, and a
    /// request the device wrote less of than asked is an `IO` error (carried item 1).
    fn outcome(&self, slot: usize, req: &Req, len: u32) -> Status {
        let writable = req.writable();
        let written = len.min(writable);
        match self.headers.status(slot) {
            // A malformed device identity is never a usable target.
            S_OK if req.op == Op::Identify && len != writable => IO,
            S_OK if written == writable => OK,
            S_UNSUPP => UNSUPPORTED,
            _ => IO,
        }
    }

    /// Request `req` is done with `status`: its reply (if its client is connected) and its
    /// client's counts; objects no longer in use go to `release`.
    fn finish(
        &mut self,
        req: Req,
        status: Status,
        replies: &mut Vec<Reply>,
        release: &mut Vec<Release<T>>,
    ) {
        let Some(client) = self.clients.get_mut(&req.conn) else {
            return;
        };
        client.in_flight = client.in_flight.saturating_sub(1);
        if req.op != Op::Flush
            && let Some(a) = client.attached.get_mut(&req.id)
        {
            a.in_flight = a.in_flight.saturating_sub(1);
        }
        if client.open {
            replies.push(Reply {
                conn: req.conn,
                bytes: status_reply(&req.header, status),
            });
        }
        self.reap(req.conn, release);
    }
}

/// The bare status reply to the request with `header`.
fn status_reply(header: &Header, status: Status) -> Vec<u8> {
    let mut bytes = vec![0u8; HEADER_LEN];
    // A header always fits its own length.
    let _ = header.reply(status).encode(&mut bytes);
    bytes
}

/// The reply `body` encodes (whole, `txid` 0), given `header`'s `txid`; a status reply if it
/// does not encode.
fn encode(header: &Header, body: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut bytes = vec![0u8; 64];
    match body(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            bytes
        }
        Err(s) => status_reply(header, s),
    }
}
