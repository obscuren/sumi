//! The frame device (phase 11 spec §5.1–§5.2): `netd`'s side of the frame protocol
//! (`sumi_proto::netdev`) on its one connection to `/dev/net0`, and smoltcp's
//! [`phy::Device`] over it.
//!
//! - **The pool.** [`SLOTS`] slots of [`SLOT_SIZE`] bytes in one memory object `netd` makes and
//!   lends with `AttachPool`: slots `0..RX_SLOTS` receive, the rest transmit. Every slot has
//!   one owner at a time (invariant NET3): `netd` reads or writes a slot only while it holds
//!   it, and a `Received` or `Sent` naming a slot the driver does not hold, or a slot of the
//!   other kind, is ignored and counted.
//! - **Receiving.** Once the pool is attached every receive slot is posted. A received frame
//!   is read out of its slot when smoltcp takes it, and the slot is posted again at the next
//!   [`NetDevice::flush`]. A frame shorter than an Ethernet header or longer than
//!   [`MAX_FRAME`] is dropped and counted, its slot posted again.
//! - **Transmitting.** smoltcp gets a transmit token only while a transmit slot is free; the
//!   frame is written after 12 zero header bytes and sent in a `Transmit` at the next flush.
//!   The slot is free again when the driver's `Sent` names it, or its `Transmit` is refused.
//! - **Requests the driver has not answered** are remembered by `txid`, and every slot handed
//!   over records the `txid` of the request that handed it: a refusal gives back only the slots
//!   that request still holds, never a slot the driver gave back and was handed again under a
//!   newer request (NET3, even with a driver that answers late or out of order). At most
//!   [`PENDING_MAX`] are remembered; past that the oldest is forgotten, so a driver that never
//!   answers cannot grow `netd`'s heap. A send the connection cannot take now (`ShouldWait`,
//!   `NoMemory`) is tried again after [`FLUSH_RETRY_NS`] if nothing comes sooner.
//! - **A refusal that leaves the device stuck** (`GetInfo` or `AttachPool` refused, a `PostRx`
//!   refused, which a working driver never does: its slots would be lost) puts the device in
//!   [`Phase::Refused`]; the stack then lets the connection go and `/dev/net0` is opened again
//!   (`crate::iface::Stack::take_refused`), with a fresh pool. Slots a refused `PostRx` held
//!   are counted ([`Counters::rx_refused`]).
//! - **The handshake.** [`NetDevice::open`] sends `GetInfo` and `AttachPool` at once; the
//!   receive slots are posted once the pool is accepted. A pool answered `BUSY` (the dead
//!   driver's DMA object is not gone yet, D2) is given up and a fresh one lent after
//!   [`ATTACH_RETRY_NS`].
//! - **Restart** (Review Focus 5, invariant NET7). When the connection closes,
//!   [`NetDevice::gone`] closes `netd`'s handle to the pool at once and forgets every slot:
//!   the dead driver's device may still write into slots it held until its DMA object's
//!   quarantine ends, so that pool is never read, written or lent again. The next
//!   [`NetDevice::open`] makes a fresh pool. smoltcp's interfaces and sockets are not here and
//!   live on; TCP retransmits what was lost.
//!
//! Nothing here calls the kernel: the pool and the connection go through [`Sys`], and the
//! program reads the connection and hands each message to [`NetDevice::message`].

use std::collections::{BTreeMap, VecDeque};

use smoltcp::phy::{self, DeviceCapabilities, Medium};
use smoltcp::time::Instant;
use sumi_abi::{Error, Handle};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::netdev::{
    self, AttachPool, Frame, GetInfo, Info, Link, MAX_BATCH, PostRx, Received, Sent, Transmit,
};
use sumi_proto::{BUSY, NOT_FOUND, OK, Status};

use crate::Ipv4;
use crate::iface::{Applied, drops_echo_request};
use crate::sys::Sys;

/// The bytes of one slot.
pub const SLOT_SIZE: u32 = 2048;
/// The slots of a pool: [`RX_SLOTS`] to receive into, the rest to transmit from.
pub const SLOTS: u32 = 64;
/// The receive slots, `0..RX_SLOTS`.
pub const RX_SLOTS: u32 = 32;
/// The `virtio_net_hdr` room at the start of every slot.
pub const HDR_LEN: usize = 12;
/// The shortest frame (an Ethernet header) and the longest (no VLAN tag) `netd` takes or sends.
pub const MIN_FRAME: usize = 14;
pub const MAX_FRAME: usize = 1514;
/// How long after a pool answered `BUSY` a fresh one is lent.
pub const ATTACH_RETRY_NS: u64 = 100_000_000;
/// The most requests remembered while the driver has not answered them (module docs): every
/// slot could be handed over in a request of its own, twice over.
pub const PENDING_MAX: usize = 2 * SLOTS as usize;
/// How long a send the driver's connection could not take waits to be tried again.
pub const FLUSH_RETRY_NS: u64 = 10_000_000;

/// What `netd` does when its first open of `/dev/net0` fails with `status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstOpen {
    /// The view has no `/dev/net0` (the optional keep found no card): serve `lo` alone until a
    /// `Configure { net0, Up }` restarts `netd`.
    NoDevice,
    /// The card is there but not answering yet (its driver restarting or slow, or an earlier
    /// `netd`'s connection still open): open it again every 200 ms, as after a driver restart.
    Retry,
}

/// Sorts a failed first open of `/dev/net0`: only `NOT_FOUND` means no card. A dead mount
/// (`UNAVAILABLE`, its driver restarting), a timeout, `BUSY` or anything else means the node is
/// in the view and its driver will be back, so `netd` keeps trying (spec §5.1 "Restart").
pub fn first_open(status: Status) -> FirstOpen {
    if status == NOT_FOUND {
        FirstOpen::NoDevice
    } else {
        FirstOpen::Retry
    }
}

/// The longest message `netd` sends: a list of [`MAX_BATCH`] frames.
const MESSAGE_MAX: usize = HEADER_LEN + 1 + MAX_BATCH * 6;

/// Who holds a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Netd,
    Driver,
}

/// A request waiting for its reply.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    Info,
    Attach,
    Rx(Vec<u32>),
    Tx(Vec<u32>),
}

/// Where the device stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No connection: never opened, or the driver is gone.
    Gone,
    /// `GetInfo` and `AttachPool` sent, not both answered.
    Attaching,
    /// The pool is attached: frames move.
    Ready,
    /// The driver refused the handshake, or a `PostRx`; nothing moves until the next
    /// [`NetDevice::open`] (module docs).
    Refused,
}

/// What a message from the driver changed, for the program to act on and log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// The pool is attached and frames move: the device's address and link.
    Ready { mac: [u8; 6], link_up: bool },
    /// The link went up or down.
    Link(bool),
    /// Something the driver answered or sent was refused or out of place.
    Trouble(String),
}

/// What the device counted since `netd` started (all connections together).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Frames handed to smoltcp.
    pub rx_frames: u64,
    /// Frames the driver reported sent.
    pub tx_frames: u64,
    /// Received frames dropped: too short or too long, naming a slot the driver did not
    /// hold, or unreadable.
    pub rx_dropped: u64,
    /// Frames smoltcp made that were not sent: no free slot, a pool write that failed, or a
    /// refused `Transmit`.
    pub tx_dropped: u64,
    /// Receive slots a refused `PostRx` held (each ends the connection: module docs).
    pub rx_refused: u64,
}

/// The limited broadcast address.
const LIMITED_BROADCAST: Ipv4 = [255, 255, 255, 255];

/// `netd`'s side of one frame device (see the module docs).
#[derive(Debug)]
pub struct NetDevice {
    conn: Option<Handle>,
    /// `netd`'s handle to the pool lent on `conn` (or about to be).
    pool: Option<Handle>,
    phase: Phase,
    owner: Vec<Owner>,
    /// Receive slots `netd` holds, to post again.
    rx_repost: Vec<u32>,
    /// Received frames smoltcp has not taken yet.
    rx_ready: VecDeque<Frame>,
    tx_free: Vec<u32>,
    /// Filled transmit slots not yet sent in a `Transmit`.
    tx_queued: Vec<Frame>,
    pending: BTreeMap<u32, Pending>,
    /// The order `pending`'s requests were sent in, oldest first (to forget the oldest).
    pending_order: VecDeque<u32>,
    /// The `txid` of the request that last handed each slot to the driver.
    slot_txid: Vec<u32>,
    next_txid: u32,
    /// When a pool answered `BUSY` is replaced by a fresh one.
    retry_at: Option<u64>,
    /// When a send the connection could not take is tried again.
    flush_at: Option<u64>,
    mac: Option<[u8; 6]>,
    link_up: bool,
    counters: Counters,
    /// Whether a ping is answered, and the broadcast addresses of the interface now: what
    /// [`drops_echo_request`] drops on the receive path (R3).
    answer_ping: bool,
    broadcasts: Vec<Ipv4>,
    /// The interface's own address now: a frame from it is forged ([`forged_source`], R7).
    own: Vec<Ipv4>,
}

impl Default for NetDevice {
    fn default() -> Self {
        NetDevice::new()
    }
}

impl NetDevice {
    /// A device with no connection yet.
    pub fn new() -> NetDevice {
        NetDevice {
            conn: None,
            pool: None,
            phase: Phase::Gone,
            owner: vec![Owner::Netd; SLOTS as usize],
            rx_repost: Vec::new(),
            rx_ready: VecDeque::new(),
            tx_free: Vec::new(),
            tx_queued: Vec::new(),
            pending: BTreeMap::new(),
            pending_order: VecDeque::new(),
            slot_txid: vec![0; SLOTS as usize],
            next_txid: 1,
            retry_at: None,
            flush_at: None,
            mac: None,
            link_up: false,
            counters: Counters::default(),
            answer_ping: true,
            broadcasts: vec![LIMITED_BROADCAST],
            own: Vec::new(),
        }
    }

    /// Answers pings or not (`answer_ping`, R3): see [`drops_echo_request`].
    pub fn with_answer_ping(mut self, answer: bool) -> NetDevice {
        self.answer_ping = answer;
        self
    }

    /// What the receive path needs of the interface's address `applied`: the broadcast
    /// addresses a ping to which is dropped (255.255.255.255 and the subnet broadcast of
    /// `applied`; a /31 or /32 has none), and its own address, a source no frame from the wire
    /// may carry ([`forged_source`]).
    pub fn set_applied(&mut self, applied: Option<&Applied>) {
        self.own.clear();
        self.own.extend(applied.map(|a| a.addr));
        self.broadcasts.clear();
        self.broadcasts.push(LIMITED_BROADCAST);
        if let Some(a) = applied.filter(|a| a.prefix <= 30) {
            let host = u32::MAX >> a.prefix;
            self.broadcasts
                .push((u32::from_be_bytes(a.addr) | host).to_be_bytes());
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The device's address, once `GetInfo` answered (kept after the driver is gone).
    pub fn mac(&self) -> Option<[u8; 6]> {
        self.mac
    }

    /// Whether frames move and the link is up.
    pub fn up(&self) -> bool {
        self.phase == Phase::Ready && self.link_up
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// The connection, while there is one.
    pub fn conn(&self) -> Option<Handle> {
        self.conn
    }

    /// When [`NetDevice::tick`] (or the next flush) has something to do.
    pub fn poll_at(&self) -> Option<u64> {
        match (self.retry_at, self.flush_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// How many requests wait for the driver's answer.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Starts on the new connection `conn` to `/dev/net0` (the first, or after a driver
    /// restart): whatever the last connection left is given up first ([`NetDevice::gone`]),
    /// a fresh pool is made, and `GetInfo` and `AttachPool` are sent. On an error the device
    /// is gone (`conn` closed).
    pub fn open(&mut self, sys: &mut impl Sys, conn: Handle) -> Result<(), Error> {
        self.gone(sys);
        self.conn = Some(conn);
        self.phase = Phase::Attaching;
        let sent = self
            .send(sys, &GetInfo, Pending::Info, |m, b| m.encode(b))
            .and_then(|_| self.attach(sys));
        if let Err(e) = sent {
            self.gone(sys);
            return Err(e);
        }
        Ok(())
    }

    /// The driver is gone (its connection closed): closes the connection and `netd`'s handle
    /// to the pool at once and forgets every slot (module docs, "Restart").
    pub fn gone(&mut self, sys: &mut impl Sys) {
        if let Some(conn) = self.conn.take() {
            sys.close(conn);
        }
        if let Some(pool) = self.pool.take() {
            sys.close(pool);
        }
        self.phase = Phase::Gone;
        self.link_up = false;
        self.owner.fill(Owner::Netd);
        self.rx_repost.clear();
        self.rx_ready.clear();
        self.tx_free.clear();
        self.tx_queued.clear();
        self.pending.clear();
        self.pending_order.clear();
        self.slot_txid.fill(0);
        self.retry_at = None;
        self.flush_at = None;
    }

    /// Lends a fresh pool (closing the one before, which was never attached).
    fn attach(&mut self, sys: &mut impl Sys) -> Result<(), Error> {
        if let Some(old) = self.pool.take() {
            sys.close(old);
        }
        let (own, lend) = sys.pool_create(u64::from(SLOTS * SLOT_SIZE))?;
        self.pool = Some(own);
        let request = AttachPool {
            slot_size: SLOT_SIZE,
            slots: SLOTS,
        };
        let mut buf = [0u8; HEADER_LEN + 8];
        let txid = self.txid();
        let sent = request
            .encode(&mut buf)
            .map_err(|_| Error::Invalid)
            .and_then(|n| {
                set_txid(&mut buf, txid).map_err(|_| Error::Invalid)?;
                let conn = self.conn.ok_or(Error::PeerClosed)?;
                sys.channel_write(conn, &buf[..n], &[lend])
            });
        match sent {
            Ok(()) => {
                self.remember(txid, Pending::Attach);
                Ok(())
            }
            Err(e) => {
                sys.close(lend);
                Err(e)
            }
        }
    }

    /// Lends a fresh pool once a `BUSY` pool's wait is over.
    pub fn tick(&mut self, sys: &mut impl Sys, now: u64) {
        if self.retry_at.is_some_and(|at| at <= now) {
            self.retry_at = None;
            if self.attach(sys).is_err() {
                self.phase = Phase::Refused;
            }
        }
    }

    fn txid(&mut self) -> u32 {
        let t = self.next_txid;
        self.next_txid = self.next_txid.wrapping_add(1).max(1);
        t
    }

    /// Remembers the request `txid` until it is answered; past [`PENDING_MAX`] the oldest is
    /// forgotten (module docs), and its answer, if it ever comes, is a reply to no request.
    fn remember(&mut self, txid: u32, what: Pending) {
        while self.pending.len() >= PENDING_MAX {
            let Some(old) = self.pending_order.pop_front() else {
                break;
            };
            self.pending.remove(&old);
        }
        self.pending.insert(txid, what);
        self.pending_order.push_back(txid);
    }

    /// The answer to `txid` came: what it asked, if it is still remembered.
    fn answered(&mut self, txid: u32) -> Option<Pending> {
        let what = self.pending.remove(&txid)?;
        if let Some(at) = self.pending_order.iter().position(|&t| t == txid) {
            self.pending_order.remove(at);
        }
        Some(what)
    }

    /// Sends the request `msg` (no handles) and remembers what it was: its `txid`.
    fn send<M>(
        &mut self,
        sys: &mut impl Sys,
        msg: &M,
        what: Pending,
        encode: impl FnOnce(&M, &mut [u8]) -> Result<usize, Status>,
    ) -> Result<u32, Error> {
        let conn = self.conn.ok_or(Error::PeerClosed)?;
        let mut buf = [0u8; MESSAGE_MAX];
        let n = encode(msg, &mut buf).map_err(|_| Error::Invalid)?;
        let txid = self.txid();
        set_txid(&mut buf, txid).map_err(|_| Error::Invalid)?;
        sys.channel_write(conn, &buf[..n], &[])?;
        self.remember(txid, what);
        Ok(txid)
    }

    /// One message from the driver (its handles are the caller's to close): what changed.
    pub fn message(&mut self, msg: &[u8], now: u64) -> Vec<Note> {
        let mut notes = Vec::new();
        let Ok(header) = Header::decode(msg) else {
            notes.push(Note::Trouble("a garbled message from the driver".into()));
            return notes;
        };
        if header.txid != 0 {
            match self.answered(header.txid) {
                Some(what) => self.reply(&header, msg, what, now, &mut notes),
                None => notes.push(Note::Trouble("a reply to no request".into())),
            }
            return notes;
        }
        match header.ordinal {
            netdev::RECEIVED => match Received::decode(msg) {
                Ok(r) => self.received(&r.frames),
                Err(_) => notes.push(Note::Trouble("a garbled Received".into())),
            },
            netdev::SENT => match Sent::decode(msg) {
                Ok(s) => self.sent(&s.slots),
                Err(_) => notes.push(Note::Trouble("a garbled Sent".into())),
            },
            netdev::LINK => match Link::decode(msg) {
                Ok(l) if l.up != self.link_up => {
                    self.link_up = l.up;
                    if self.phase == Phase::Ready {
                        notes.push(Note::Link(l.up));
                    }
                }
                Ok(_) => {}
                Err(_) => notes.push(Note::Trouble("a garbled Link".into())),
            },
            // An event of a newer driver: nothing to do.
            _ => {}
        }
        notes
    }

    fn reply(
        &mut self,
        header: &Header,
        msg: &[u8],
        what: Pending,
        now: u64,
        notes: &mut Vec<Note>,
    ) {
        let refused = |what: &str| Note::Trouble(format!("{what} refused ({:#x})", header.status));
        match what {
            Pending::Info => match Info::decode(msg) {
                Ok(info) => {
                    self.mac = Some(info.mac);
                    self.link_up = info.link_up;
                }
                Err(_) => {
                    notes.push(refused("GetInfo"));
                    self.phase = Phase::Refused;
                }
            },
            Pending::Attach => match header.status {
                OK if self.phase == Phase::Attaching => match self.mac {
                    Some(mac) => {
                        self.phase = Phase::Ready;
                        self.rx_repost = (0..RX_SLOTS).collect();
                        self.tx_free = (RX_SLOTS..SLOTS).rev().collect();
                        notes.push(Note::Ready {
                            mac,
                            link_up: self.link_up,
                        });
                    }
                    None => self.phase = Phase::Refused,
                },
                OK => {}
                BUSY if self.phase == Phase::Attaching => {
                    self.retry_at = Some(now.saturating_add(ATTACH_RETRY_NS));
                }
                _ => {
                    notes.push(refused("AttachPool"));
                    self.phase = Phase::Refused;
                }
            },
            Pending::Rx(slots) if header.status != OK => {
                // A refusal changed nothing, so the slots this request still holds are
                // `netd`'s again. They are not posted again (the driver would refuse them the
                // same way): the device is stuck, and the connection starts over (module docs).
                for s in self.still_held(&slots, header.txid) {
                    self.owner[s as usize] = Owner::Netd;
                    self.counters.rx_refused += 1;
                }
                notes.push(refused("PostRx"));
                self.phase = Phase::Refused;
            }
            Pending::Tx(slots) if header.status != OK => {
                for s in self.still_held(&slots, header.txid) {
                    self.owner[s as usize] = Owner::Netd;
                    self.tx_free.push(s);
                    self.counters.tx_dropped += 1;
                }
                notes.push(refused("Transmit"));
            }
            Pending::Rx(_) | Pending::Tx(_) => {}
        }
    }

    /// The slots of `slots` the driver still holds by the request `txid` (module docs).
    fn still_held(&self, slots: &[u32], txid: u32) -> Vec<u32> {
        slots
            .iter()
            .copied()
            .filter(|&s| {
                self.owner[s as usize] == Owner::Driver && self.slot_txid[s as usize] == txid
            })
            .collect()
    }

    /// The driver gave back receive slots with frames.
    fn received(&mut self, frames: &[Frame]) {
        for f in frames {
            let ours = f.slot < RX_SLOTS && self.owner[f.slot as usize] == Owner::Driver;
            if !ours {
                self.counters.rx_dropped += 1;
                continue;
            }
            self.owner[f.slot as usize] = Owner::Netd;
            if (MIN_FRAME..=MAX_FRAME).contains(&usize::from(f.len)) {
                self.rx_ready.push_back(*f);
            } else {
                self.counters.rx_dropped += 1;
                self.rx_repost.push(f.slot);
            }
        }
    }

    /// The driver gave back transmit slots it sent.
    fn sent(&mut self, slots: &[u32]) {
        for &s in slots {
            let ours = (RX_SLOTS..SLOTS).contains(&s) && self.owner[s as usize] == Owner::Driver;
            if ours {
                self.owner[s as usize] = Owner::Netd;
                self.tx_free.push(s);
                self.counters.tx_frames += 1;
            }
        }
    }

    /// Sends what waits: receive slots to post again, and frames to transmit. What the
    /// connection cannot take now (`ShouldWait`, `NoMemory`) is tried again at the next flush,
    /// at the latest after [`FLUSH_RETRY_NS`] ([`NetDevice::poll_at`]).
    pub fn flush(&mut self, sys: &mut impl Sys) {
        self.flush_at = None;
        if self.phase != Phase::Ready {
            return;
        }
        let mut stalled = false;
        while !self.rx_repost.is_empty() {
            let n = self.rx_repost.len().min(MAX_BATCH);
            let slots: Vec<u32> = self.rx_repost[..n].to_vec();
            let msg = PostRx {
                slots: slots.clone(),
            };
            let Ok(txid) = self.send(sys, &msg, Pending::Rx(slots.clone()), |m, b| m.encode(b))
            else {
                stalled = true;
                break;
            };
            self.hand_over(&slots, txid);
            self.rx_repost.drain(..n);
        }
        while !stalled && !self.tx_queued.is_empty() {
            let n = self.tx_queued.len().min(MAX_BATCH);
            let frames: Vec<Frame> = self.tx_queued[..n].to_vec();
            let slots: Vec<u32> = frames.iter().map(|f| f.slot).collect();
            let msg = Transmit { frames };
            let Ok(txid) = self.send(sys, &msg, Pending::Tx(slots.clone()), |m, b| m.encode(b))
            else {
                stalled = true;
                break;
            };
            self.hand_over(&slots, txid);
            self.tx_queued.drain(..n);
        }
        if stalled {
            self.flush_at = Some(sys.now().saturating_add(FLUSH_RETRY_NS));
        }
    }

    /// `slots` went to the driver in the request `txid`.
    fn hand_over(&mut self, slots: &[u32], txid: u32) {
        for &s in slots {
            self.owner[s as usize] = Owner::Driver;
            self.slot_txid[s as usize] = txid;
        }
    }

    /// The next received frame's bytes (dropping frames that cannot be read, forged
    /// sources: [`forged_source`], and echo requests: [`drops_echo_request`]); its slot is
    /// posted again at the next flush.
    fn next_frame(&mut self, sys: &mut impl Sys) -> Option<Vec<u8>> {
        let pool = self.pool?;
        while let Some(f) = self.rx_ready.pop_front() {
            self.rx_repost.push(f.slot);
            let mut bytes = vec![0u8; usize::from(f.len)];
            let at = u64::from(f.slot * SLOT_SIZE) + HDR_LEN as u64;
            if sys.pool_read(pool, at, &mut bytes).is_ok()
                && !forged_source(&bytes, &self.own)
                && !drops_echo_request(&bytes, self.answer_ping, &self.broadcasts)
            {
                self.counters.rx_frames += 1;
                return Some(bytes);
            }
            self.counters.rx_dropped += 1;
        }
        None
    }

    /// Whether smoltcp would get a transmit token now.
    pub fn can_transmit(&self) -> bool {
        self.phase == Phase::Ready && !self.tx_free.is_empty()
    }

    /// Fills a free transmit slot with a frame of `len` bytes made by `f`, and queues it. With
    /// no free slot, or a frame too long, `f` fills a scratch buffer that is dropped.
    fn fill<R>(&mut self, sys: &mut impl Sys, len: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
        let mut buf = vec![0u8; HDR_LEN + len];
        let r = f(&mut buf[HDR_LEN..]);
        let slot = match (self.pool, len) {
            (Some(pool), MIN_FRAME..=MAX_FRAME) if self.phase == Phase::Ready => {
                self.tx_free.pop().map(|s| (pool, s))
            }
            _ => None,
        };
        let Some((pool, slot)) = slot else {
            self.counters.tx_dropped += 1;
            return r;
        };
        // The header bytes are zeros: no offloads (spec §5.1).
        if sys
            .pool_write(pool, u64::from(slot * SLOT_SIZE), &buf)
            .is_err()
        {
            self.tx_free.push(slot);
            self.counters.tx_dropped += 1;
            return r;
        }
        self.tx_queued.push(Frame {
            slot,
            // At most MAX_FRAME: fits.
            len: len as u16,
        });
        r
    }

    /// smoltcp's view of this device for one poll.
    pub fn phy<'a, S: Sys>(&'a mut self, sys: &'a mut S) -> Phy<'a, S> {
        Phy { dev: self, sys }
    }
}

/// Whether `frame` is an IPv4 packet from a loopback address (127/8) or from one of `own`,
/// the interface's own addresses: no such packet comes from the wire, since the machine
/// reaches 127/8 and its own addresses only through `lo` (R7). So one is a peer forging a
/// local source, to pass as a local peer a UDP socket has sent to (invariants NET4, NET10);
/// Linux drops these as martians too (`accept_local=0`). Dropped before smoltcp sees it, for
/// every protocol, and counted.
pub fn forged_source(frame: &[u8], own: &[Ipv4]) -> bool {
    const ETHERTYPE_IPV4: [u8; 2] = [0x08, 0x00];
    const SRC_AT: usize = 14 + 12;
    if frame.len() < SRC_AT + 4 || frame[12..14] != ETHERTYPE_IPV4 {
        return false;
    }
    let src: Ipv4 = [
        frame[SRC_AT],
        frame[SRC_AT + 1],
        frame[SRC_AT + 2],
        frame[SRC_AT + 3],
    ];
    src[0] == 127 || own.contains(&src)
}

/// [`phy::Device`] over a [`NetDevice`] and the [`Sys`] its pool is reached through.
pub struct Phy<'a, S: Sys> {
    dev: &'a mut NetDevice,
    sys: &'a mut S,
}

/// A received frame, already out of its slot.
pub struct RxToken(Vec<u8>);

impl phy::RxToken for RxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.0)
    }
}

/// A frame to send, written into a free slot when consumed.
pub struct TxToken<'a, S: Sys> {
    dev: &'a mut NetDevice,
    sys: &'a mut S,
}

impl<S: Sys> phy::TxToken for TxToken<'_, S> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        self.dev.fill(self.sys, len, f)
    }
}

impl<S: Sys> phy::Device for Phy<'_, S> {
    type RxToken<'b>
        = RxToken
    where
        Self: 'b;
    type TxToken<'b>
        = TxToken<'b, S>
    where
        Self: 'b;

    fn receive(&mut self, _: Instant) -> Option<(RxToken, TxToken<'_, S>)> {
        let bytes = self.dev.next_frame(self.sys)?;
        Some((
            RxToken(bytes),
            TxToken {
                dev: self.dev,
                sys: self.sys,
            },
        ))
    }

    fn transmit(&mut self, _: Instant) -> Option<TxToken<'_, S>> {
        if !self.dev.can_transmit() {
            return None;
        }
        Some(TxToken {
            dev: self.dev,
            sys: self.sys,
        })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        // For an Ethernet medium smoltcp counts the frame's header in its MTU.
        caps.max_transmission_unit = MAX_FRAME;
        caps
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! A fake driver for the host tests: what `netd` sent, and the driver's answers.

    use sumi_abi::Handle;
    use sumi_proto::header::{HEADER_LEN, Header, set_txid};
    use sumi_proto::netdev::{self, Frame, Info, Link, PostRx, Received, Sent, Transmit};
    use sumi_proto::{OK, Status};

    use super::{HDR_LEN, NetDevice, Note, SLOT_SIZE};
    use crate::sys::Fake;

    pub const MAC: [u8; 6] = [0x52, 0x54, 0, 0x12, 0x34, 0x56];

    /// The messages `netd` sent on `conn` since `from`: (header, bytes, handles).
    pub fn sent_on(fake: &Fake, conn: u64, from: usize) -> Vec<(Header, Vec<u8>, Vec<u64>)> {
        fake.sent[from..]
            .iter()
            .filter(|(c, _, _)| *c == conn)
            .map(|(_, b, h)| (Header::decode(b).unwrap(), b.clone(), h.clone()))
            .collect()
    }

    /// The last request of `ordinal` sent on `conn`.
    pub fn last(fake: &Fake, conn: u64, ordinal: u32) -> (Header, Vec<u8>, Vec<u64>) {
        sent_on(fake, conn, 0)
            .into_iter()
            .rev()
            .find(|(h, _, _)| h.ordinal == ordinal)
            .unwrap_or_else(|| panic!("no request {ordinal:#x} on {conn}"))
    }

    /// The bare status reply to `request`.
    pub fn status_reply(request: &Header, status: Status) -> Vec<u8> {
        let mut b = vec![0u8; HEADER_LEN];
        request.reply(status).encode(&mut b).unwrap();
        b
    }

    pub fn info_reply(request: &Header, link_up: bool) -> Vec<u8> {
        let mut b = vec![0u8; 128];
        let n = Info {
            mac: MAC,
            mtu: 1500,
            link_up,
            rx_frames: 0,
            tx_frames: 0,
            rx_dropped: 0,
        }
        .encode(&mut b)
        .unwrap();
        b.truncate(n);
        set_txid(&mut b, request.txid).unwrap();
        b
    }

    pub fn event<M>(m: &M, encode: impl FnOnce(&M, &mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
        let mut b = vec![0u8; 1024];
        let n = encode(m, &mut b).unwrap();
        b.truncate(n);
        b
    }

    pub fn received(frames: &[(u32, u16)]) -> Vec<u8> {
        let frames = frames
            .iter()
            .map(|&(slot, len)| Frame { slot, len })
            .collect();
        event(&Received { frames }, |m, b| m.encode(b))
    }

    pub fn sent(slots: &[u32]) -> Vec<u8> {
        event(
            &Sent {
                slots: slots.to_vec(),
            },
            |m, b| m.encode(b),
        )
    }

    pub fn link(up: bool) -> Vec<u8> {
        event(&Link { up }, |m, b| m.encode(b))
    }

    /// The slots of every `PostRx` sent on `conn` since `from`.
    pub fn posted(fake: &Fake, conn: u64, from: usize) -> Vec<u32> {
        sent_on(fake, conn, from)
            .into_iter()
            .filter(|(h, _, _)| h.ordinal == netdev::POST_RX)
            .flat_map(|(_, b, _)| PostRx::decode(&b).unwrap().slots)
            .collect()
    }

    /// The frames of every `Transmit` sent on `conn` since `from`.
    pub fn transmitted(fake: &Fake, conn: u64, from: usize) -> Vec<Frame> {
        sent_on(fake, conn, from)
            .into_iter()
            .filter(|(h, _, _)| h.ordinal == netdev::TRANSMIT)
            .flat_map(|(_, b, _)| Transmit::decode(&b).unwrap().frames)
            .collect()
    }

    /// Opens `dev` on `conn` and answers its handshake as a driver does: the notes of the
    /// answers.
    pub fn bring_up(dev: &mut NetDevice, fake: &mut Fake, conn: u64, now: u64) -> Vec<Note> {
        dev.open(fake, Handle(conn)).unwrap();
        let (info, _, _) = last(fake, conn, netdev::GET_INFO);
        let (attach, _, _) = last(fake, conn, netdev::ATTACH_POOL);
        let mut notes = dev.message(&info_reply(&info, true), now);
        notes.extend(dev.message(&status_reply(&attach, OK), now));
        notes
    }

    /// Writes `frame` into receive slot `slot` of `pool`, as the device would.
    pub fn deliver(fake: &mut Fake, pool: u64, slot: u32, frame: &[u8]) {
        let at = (slot * SLOT_SIZE) as usize + HDR_LEN;
        fake.pools.get_mut(&pool).unwrap()[at..at + frame.len()].copy_from_slice(frame);
    }
}

#[cfg(test)]
mod tests {
    use smoltcp::phy::{Device, RxToken as _, TxToken as _};
    use smoltcp::time::Instant;
    use sumi_abi::Handle;
    use sumi_proto::netdev;
    use sumi_proto::{BUSY, OK};

    use super::testing::*;
    use super::*;
    use crate::sys::Fake;

    const CONN: u64 = 7;
    const T0: Instant = Instant::ZERO;

    /// A receive slot the driver filled comes back to smoltcp once, and is posted again after
    /// smoltcp took its frame, not before; slots the driver does not hold are ignored.
    #[test]
    fn rx_slots_are_reposted_after_delivery() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        let notes = bring_up(&mut dev, &mut fake, CONN, 0);
        assert_eq!(
            notes,
            [Note::Ready {
                mac: MAC,
                link_up: true
            }]
        );
        // Nothing is posted before the pool is attached; then every receive slot, once.
        dev.flush(&mut fake);
        assert_eq!(posted(&fake, CONN, 0), (0..RX_SLOTS).collect::<Vec<_>>());
        let pool = fake.pools_made[0].0;
        let frame: Vec<u8> = (0..60u8).collect();
        deliver(&mut fake, pool, 3, &frame);
        let mark = fake.sent.len();
        // The driver's `PostRx` reply, then the frame.
        let (post, _, _) = last(&fake, CONN, netdev::POST_RX);
        assert!(dev.message(&status_reply(&post, OK), 0).is_empty());
        dev.message(&received(&[(3, 60), (40, 60), (3, 60)]), 0);
        // Slot 40 is a transmit slot, and slot 3's second report names a slot `netd` holds.
        assert_eq!(dev.counters().rx_dropped, 2);
        // Not posted again while smoltcp has not taken it.
        dev.flush(&mut fake);
        assert!(posted(&fake, CONN, mark).is_empty());
        let (rx, _) = dev.phy(&mut fake).receive(T0).expect("a frame");
        let got = rx.consume(|b| b.to_vec());
        assert_eq!(got, frame);
        assert!(dev.phy(&mut fake).receive(T0).is_none());
        dev.flush(&mut fake);
        assert_eq!(posted(&fake, CONN, mark), [3]);
        assert_eq!(dev.counters().rx_frames, 1);
        // A frame too short to be one is dropped and its slot posted again at once.
        let mark = fake.sent.len();
        dev.message(&received(&[(5, 13)]), 0);
        assert!(dev.phy(&mut fake).receive(T0).is_none());
        dev.flush(&mut fake);
        assert_eq!(posted(&fake, CONN, mark), [5]);
        assert_eq!(dev.counters().rx_dropped, 3);
    }

    /// smoltcp gets a transmit token only while a transmit slot is free; a slot is free again
    /// when the driver's `Sent` names it, or its `Transmit` is refused.
    #[test]
    fn tx_waits_for_free_slots() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        // No token before the pool is attached.
        dev.open(&mut fake, Handle(CONN)).unwrap();
        assert!(dev.phy(&mut fake).transmit(T0).is_none());
        dev.gone(&mut fake);
        bring_up(&mut dev, &mut fake, CONN, 0);
        let pool = fake.pools_made.last().unwrap().0;
        let tx_slots = (SLOTS - RX_SLOTS) as usize;
        for i in 0..tx_slots {
            let mut phy = dev.phy(&mut fake);
            let tx = phy.transmit(T0).expect("a free slot");
            tx.consume(60, |b| b.fill(i as u8));
        }
        assert!(dev.phy(&mut fake).transmit(T0).is_none());
        let mark = fake.sent.len();
        dev.flush(&mut fake);
        let frames = transmitted(&fake, CONN, mark);
        assert_eq!(frames.len(), tx_slots);
        assert!(frames.iter().all(|f| f.len == 60 && f.slot >= RX_SLOTS));
        // Each slot holds 12 zero header bytes, then its frame.
        let first = frames[0].slot;
        let at = (first * SLOT_SIZE) as usize;
        let bytes = &fake.pools[&pool][at..at + HDR_LEN + 60];
        assert!(bytes[..HDR_LEN].iter().all(|&b| b == 0));
        assert!(bytes[HDR_LEN..].iter().all(|&b| b == 0));
        // Still no slot until the driver says one was sent.
        assert!(dev.phy(&mut fake).transmit(T0).is_none());
        dev.message(&sent(&[first]), 0);
        assert!(dev.phy(&mut fake).transmit(T0).is_some());
        assert_eq!(dev.counters().tx_frames, 1);
        // A `Sent` naming a slot `netd` holds frees nothing more.
        dev.message(&sent(&[first, 3]), 0);
        assert_eq!(dev.counters().tx_frames, 1);
        // A refused `Transmit` gives its slots back.
        let (tx, _, _) = last(&fake, CONN, netdev::TRANSMIT);
        dev.message(
            &status_reply(&tx, sumi_proto::from_error(sumi_abi::Error::Invalid)),
            0,
        );
        let mut free = 0;
        while let Some(tx) = dev.phy(&mut fake).transmit(T0) {
            tx.consume(60, |_| ());
            free += 1;
        }
        assert_eq!(free, tx_slots);
        // A token that finds no slot (taken by the receive token's reply) drops the frame.
        let before = dev.counters().tx_dropped;
        dev.fill(&mut fake, 60, |_| ());
        assert_eq!(dev.counters().tx_dropped, before + 1);
    }

    /// Review Focus 5: when the driver goes, `netd` closes the old pool at once and never
    /// reads, writes or lends it again; the next connection gets a fresh pool, every slot
    /// starts over, and a pool answered `BUSY` is replaced by another fresh one.
    #[test]
    fn driver_restart_takes_a_fresh_pool() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        bring_up(&mut dev, &mut fake, CONN, 0);
        dev.flush(&mut fake);
        let (old, old_lent) = fake.pools_made[0];
        let (attach, _, handles) = last(&fake, CONN, netdev::ATTACH_POOL);
        assert_eq!(attach.ordinal, netdev::ATTACH_POOL);
        assert_eq!(handles, [old_lent]);
        // A frame waits and a transmit is queued when the driver goes.
        deliver(&mut fake, old, 0, &[1u8; 60]);
        dev.message(&received(&[(0, 60)]), 0);
        dev.phy(&mut fake).transmit(T0).unwrap().consume(60, |_| ());
        dev.gone(&mut fake);
        assert_eq!(dev.phase(), Phase::Gone);
        assert!(fake.closed.contains(&CONN) && fake.closed.contains(&old));
        let touched = fake.pool_access.len();
        assert!(dev.phy(&mut fake).receive(T0).is_none());
        assert!(dev.phy(&mut fake).transmit(T0).is_none());
        dev.flush(&mut fake);
        // The new driver: a fresh pool, lent on the new connection.
        let conn2 = CONN + 1;
        dev.open(&mut fake, Handle(conn2)).unwrap();
        let (new, new_lent) = fake.pools_made[1];
        assert_ne!(new, old);
        let (attach, _, handles) = last(&fake, conn2, netdev::ATTACH_POOL);
        assert_eq!(handles, [new_lent]);
        // `BUSY`: the dead driver's DMA object is not gone yet. A fresh pool after the wait.
        dev.message(&status_reply(&attach, BUSY), 1_000);
        assert_eq!(dev.poll_at(), Some(1_000 + ATTACH_RETRY_NS));
        dev.tick(&mut fake, 1_000 + ATTACH_RETRY_NS - 1);
        assert_eq!(fake.pools_made.len(), 2);
        dev.tick(&mut fake, 1_000 + ATTACH_RETRY_NS);
        let (newer, newer_lent) = fake.pools_made[2];
        assert!(fake.closed.contains(&new));
        let (info, _, _) = last(&fake, conn2, netdev::GET_INFO);
        dev.message(&info_reply(&info, true), 0);
        let (attach, _, handles) = last(&fake, conn2, netdev::ATTACH_POOL);
        assert_eq!(handles, [newer_lent]);
        let notes = dev.message(&status_reply(&attach, OK), 0);
        assert!(matches!(notes[..], [Note::Ready { .. }]));
        dev.flush(&mut fake);
        assert_eq!(posted(&fake, conn2, 0), (0..RX_SLOTS).collect::<Vec<_>>());
        // Traffic on the new pool; the old one is never touched again.
        deliver(&mut fake, newer, 2, &[2u8; 60]);
        dev.message(&received(&[(2, 60)]), 0);
        let mut phy = dev.phy(&mut fake);
        let (rx, tx) = phy.receive(T0).unwrap();
        assert_eq!(rx.consume(|b| b.to_vec()), vec![2u8; 60]);
        tx.consume(60, |_| ());
        assert!(
            fake.pool_access[touched..]
                .iter()
                .all(|&p| p != old && p != new),
            "{:?}",
            &fake.pool_access[touched..]
        );
        // Nothing of the old connection's slots carried over: every transmit slot is free.
        let mut free = 0;
        while let Some(tx) = dev.phy(&mut fake).transmit(T0) {
            tx.consume(60, |_| ());
            free += 1;
        }
        assert_eq!(free, (SLOTS - RX_SLOTS) as usize - 1);
    }

    /// Only `NOT_FOUND` means no card; any other failed first open is tried again.
    #[test]
    fn only_a_missing_node_means_no_device() {
        use super::{FirstOpen, first_open};
        assert_eq!(first_open(sumi_proto::NOT_FOUND), FirstOpen::NoDevice);
        // A dead mount (driver restarting), a timeout, a busy driver: the card comes back.
        for status in [
            sumi_proto::UNAVAILABLE,
            sumi_proto::BUSY,
            sumi_proto::from_error(sumi_abi::Error::TimedOut),
            sumi_proto::from_error(sumi_abi::Error::PeerClosed),
        ] {
            assert_eq!(first_open(status), FirstOpen::Retry, "{status:?}");
        }
    }

    /// NET3 with a driver that answers late: a `Transmit` refused after its slot came back
    /// (`Sent`) and went out again under a newer request gives nothing back, so `netd` never
    /// writes a slot the driver holds.
    #[test]
    fn late_refusal_gives_back_only_slots_it_still_holds() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        bring_up(&mut dev, &mut fake, CONN, 0);
        dev.phy(&mut fake).transmit(T0).unwrap().consume(60, |_| ());
        dev.flush(&mut fake);
        let (first, _, _) = last(&fake, CONN, netdev::TRANSMIT);
        let slot = transmitted(&fake, CONN, 0)[0].slot;
        dev.message(&sent(&[slot]), 0);
        // The same slot goes out again, under a newer `Transmit`.
        let mark = fake.sent.len();
        dev.phy(&mut fake).transmit(T0).unwrap().consume(60, |_| ());
        dev.flush(&mut fake);
        assert_eq!(transmitted(&fake, CONN, mark)[0].slot, slot);
        let before = dev.counters().tx_dropped;
        dev.message(
            &status_reply(&first, sumi_proto::from_error(sumi_abi::Error::Invalid)),
            0,
        );
        assert_eq!(dev.counters().tx_dropped, before);
        let mut free = Vec::new();
        while let Some(tx) = dev.phy(&mut fake).transmit(T0) {
            tx.consume(60, |_| ());
            free.push(dev.tx_queued.last().unwrap().slot);
        }
        assert_eq!(free.len(), (SLOTS - RX_SLOTS) as usize - 1);
        assert!(!free.contains(&slot), "{free:?}");
    }

    /// A refused `PostRx` (a working driver never refuses one) leaves its slots counted and
    /// the device `Refused`, for the stack to open the node again; nothing is posted after.
    #[test]
    fn refused_post_rx_is_counted_and_refuses_the_device() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        bring_up(&mut dev, &mut fake, CONN, 0);
        dev.flush(&mut fake);
        let (post, _, _) = last(&fake, CONN, netdev::POST_RX);
        let notes = dev.message(
            &status_reply(&post, sumi_proto::from_error(sumi_abi::Error::Invalid)),
            0,
        );
        assert!(matches!(notes[..], [Note::Trouble(_)]), "{notes:?}");
        assert_eq!(dev.phase(), Phase::Refused);
        assert_eq!(dev.counters().rx_refused, u64::from(RX_SLOTS));
        let mark = fake.sent.len();
        dev.flush(&mut fake);
        assert!(posted(&fake, CONN, mark).is_empty());
        assert!(dev.phy(&mut fake).transmit(T0).is_none());
    }

    /// A driver that hands slots back but never answers a request cannot grow what `netd`
    /// remembers past [`PENDING_MAX`]; the answer to a forgotten request is a reply to none.
    #[test]
    fn unanswered_requests_are_capped() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        bring_up(&mut dev, &mut fake, CONN, 0);
        dev.flush(&mut fake);
        let (oldest, _, _) = last(&fake, CONN, netdev::POST_RX);
        for _ in 0..PENDING_MAX + 8 {
            // Frames too short: every slot comes back and is posted again at once.
            let frames: Vec<(u32, u16)> = (0..RX_SLOTS).map(|s| (s, 1)).collect();
            dev.message(&received(&frames), 0);
            dev.flush(&mut fake);
        }
        assert!(dev.pending() <= PENDING_MAX, "{}", dev.pending());
        let notes = dev.message(&status_reply(&oldest, OK), 0);
        assert_eq!(notes, [Note::Trouble("a reply to no request".into())]);
        assert_eq!(dev.phase(), Phase::Ready);
    }

    /// A flush the connection cannot take now (`ShouldWait`) is tried again after
    /// [`FLUSH_RETRY_NS`] at the latest, without waiting for another event.
    #[test]
    fn stalled_flush_is_retried() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        bring_up(&mut dev, &mut fake, CONN, 0);
        assert_eq!(dev.poll_at(), None);
        fake.now = 5;
        fake.channel_refusal
            .insert(CONN, sumi_abi::Error::ShouldWait);
        dev.flush(&mut fake);
        assert!(posted(&fake, CONN, 0).is_empty());
        assert_eq!(dev.poll_at(), Some(5 + FLUSH_RETRY_NS));
        fake.channel_refusal.remove(&CONN);
        dev.flush(&mut fake);
        assert_eq!(posted(&fake, CONN, 0), (0..RX_SLOTS).collect::<Vec<_>>());
        assert_eq!(dev.poll_at(), None);
    }

    /// A link change is reported once the device is ready, and a refused pool stops it.
    #[test]
    fn link_and_refusal() {
        let mut fake = Fake::default();
        let mut dev = NetDevice::new();
        bring_up(&mut dev, &mut fake, CONN, 0);
        assert!(dev.up());
        assert_eq!(dev.message(&link(false), 0), [Note::Link(false)]);
        assert!(!dev.up());
        assert!(dev.message(&link(false), 0).is_empty());
        dev.open(&mut fake, Handle(CONN + 1)).unwrap();
        let (attach, _, _) = last(&fake, CONN + 1, netdev::ATTACH_POOL);
        let notes = dev.message(
            &status_reply(&attach, sumi_proto::from_error(sumi_abi::Error::Invalid)),
            0,
        );
        assert!(matches!(notes[..], [Note::Trouble(_)]));
        assert_eq!(dev.phase(), Phase::Refused);
        assert!(dev.phy(&mut fake).transmit(T0).is_none());
    }
}
