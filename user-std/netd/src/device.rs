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
//! - **Next hops** (invariant NET11). smoltcp sends every unicast packet to one made-up address
//!   ([`crate::onehop::HOP_MAC`]), and the device finds the real one by the packet's IP
//!   destination ([`crate::neigh`]): it asks, keeps the packet until the answer comes, and
//!   writes the address in. A packet with no way to its destination is dropped and counted. All
//!   ARP from the wire ends here, and so does any smoltcp would ever send. Asks and packets
//!   whose hop answered take free slots before smoltcp gets one.
//! - **ARP requests for our address** are answered here, a probe from 0.0.0.0 (RFC 5227) too,
//!   never to a broadcast or multicast address. At most [`ANSWERS_MAX`] slots carry answers at a
//!   time and as many requests wait; past that a request is dropped (whoever asks, asks
//!   again), so a flood of them leaves the other slots to the programs.
//! - **The network's broadcast address** is unknown to smoltcp, whose own network is a `/32`: a
//!   packet to it is handed on as one to 255.255.255.255 ([`crate::frames::to_all_ones`]), and
//!   one from it is dropped. The other filters see the packet as it came.
//! - **Restart** (Review Focus 5, invariant NET7). When the connection closes,
//!   [`NetDevice::gone`] closes `netd`'s handle to the pool at once and forgets every slot:
//!   the dead driver's device may still write into slots it held until its DMA object's
//!   quarantine ends, so that pool is never read, written or lent again. The next
//!   [`NetDevice::open`] makes a fresh pool. smoltcp's interfaces and sockets are not here and
//!   live on; TCP retransmits what was lost. What waits for a next hop is kept, within
//!   [`crate::neigh`]'s bounds, and its hop asked for from the start once the next driver is
//!   ready; the card's own address, which may be another one by then, is written into a packet
//!   as it leaves.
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
use crate::conf::gateway_on_network;
use crate::echo::{broadcasts, drops_echo_request};
use crate::frames::{self, Arp, EVERYONE, Flow, Mac};
use crate::iface::{Applied, ns};
use crate::neigh::{Dropped, Neighbours, Net, Route, Share};
use crate::onehop::{HOP_MAC, OneHop};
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

/// The most transmit slots holding answers to ARP requests at a time, and the most requests
/// waiting for one.
pub const ANSWERS_MAX: usize = 4;

/// Whose an outgoing packet is, asked only for one that has to wait.
pub type Owners<'a> = &'a dyn Fn(Flow) -> Share;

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
    /// Frames taken: handed to smoltcp, or ARP.
    pub rx_frames: u64,
    /// Frames the driver reported sent.
    pub tx_frames: u64,
    /// Received frames dropped: too short or too long, naming a slot the driver did not
    /// hold, or unreadable.
    pub rx_dropped: u64,
    /// Frames made here that were not sent: no free slot, a pool write that failed, a refused
    /// `Transmit`, or no way to their destination. What was dropped while it waited for a next
    /// hop is counted apart ([`NetDevice::hops_dropped`]).
    pub tx_dropped: u64,
    /// Receive slots a refused `PostRx` held (each ends the connection: module docs).
    pub rx_refused: u64,
}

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
    /// The interface's own addresses now: a frame from one is forged ([`forged_source`], R7).
    own: Vec<Ipv4>,
    /// The next hops, and what waits for them.
    neighbours: Neighbours,
    /// What smoltcp is told of its next hop.
    one_hop: OneHop,
    /// Whom to answer that asked for our address, at most [`ANSWERS_MAX`].
    answers: VecDeque<(Mac, Ipv4)>,
    /// The transmit slots that carry answers.
    answer_slots: Vec<u32>,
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
            broadcasts: broadcasts(None),
            own: Vec::new(),
            neighbours: Neighbours::new(),
            one_hop: OneHop::default(),
            answers: VecDeque::new(),
            answer_slots: Vec::new(),
        }
    }

    /// Answers pings or not (`answer_ping`, R3): see [`drops_echo_request`].
    pub fn with_answer_ping(mut self, answer: bool) -> NetDevice {
        self.answer_ping = answer;
        self
    }

    /// What the receive path needs of the address on the interface (`None` while it has none,
    /// or is down): the broadcast addresses a ping to which is dropped ([`broadcasts`]), and
    /// its own address, a source no frame from the wire may carry ([`forged_source`]); and the
    /// network it is on, for the next hops. It stands until the next call, driver restarts
    /// included. Called right after [`crate::onehop::place`].
    pub fn set_applied(&mut self, applied: Option<&Applied>) {
        self.own = applied.map(|a| a.addr).into_iter().collect();
        self.broadcasts = broadcasts(applied.map(|a| (a.addr, a.prefix)));
        self.one_hop.set(self.own.clone());
        self.answers.clear();
        self.neighbours.set_net(applied.map(|a| {
            let usable = |g: &Ipv4| gateway_on_network(a.addr, a.prefix, *g);
            Net {
                addr: a.addr,
                prefix: a.prefix,
                gateway: a.gateway.filter(usable),
            }
        }));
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

    /// The packets dropped while they waited for a next hop.
    pub fn hops_dropped(&self) -> Dropped {
        self.neighbours.dropped()
    }

    /// The connection, while there is one.
    pub fn conn(&self) -> Option<Handle> {
        self.conn
    }

    /// When [`NetDevice::tick`] (or the next flush) has something to do. With no slot free an
    /// ask waits for the driver's `Sent`.
    pub fn poll_at(&self) -> Option<u64> {
        let ready = self.phase == Phase::Ready;
        let hops = ready.then(|| self.neighbours.poll_at(self.can_transmit()));
        [self.retry_at, self.flush_at, hops.flatten()]
            .into_iter()
            .flatten()
            .min()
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
        self.answers.clear();
        self.answer_slots.clear();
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

    /// Lends a fresh pool once a `BUSY` pool's wait is over, and asks for the next hops due.
    pub fn tick(&mut self, sys: &mut impl Sys, now: u64) {
        if self.retry_at.is_some_and(|at| at <= now) {
            self.retry_at = None;
            if self.attach(sys).is_err() {
                self.phase = Phase::Refused;
            }
        }
        self.send_waiting(sys, now);
    }

    /// Sends what goes before smoltcp's frames, as long as slots are free: answers to ARP
    /// requests, asks for next hops, and packets whose hop answered. Gives up the hops whose
    /// time is over. Nothing without a driver: the asking stands still (module docs,
    /// "Restart").
    pub fn send_waiting(&mut self, sys: &mut impl Sys, now: u64) {
        let (Phase::Ready, Some(mac)) = (self.phase, self.mac) else {
            return;
        };
        if let Some(net) = self.neighbours.net() {
            let arp = |request, to| Arp {
                request,
                mac,
                from: net.addr,
                to,
            };
            while self.answer_slots.len() < ANSWERS_MAX
                && self.can_transmit()
                && let Some((asker, to)) = self.answers.pop_front()
            {
                let slot = self.put(sys, &arp(false, to).frame(asker));
                self.answer_slots.extend(slot);
            }
            while let Some(hop) = self.neighbours.next_ask(now, self.can_transmit()) {
                self.put(sys, &arp(true, hop).frame(EVERYONE));
            }
        }
        while self.can_transmit()
            && let Some(mut frame) = self.neighbours.next_answered()
        {
            frame[6..12].copy_from_slice(&mac);
            self.put(sys, &frame);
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
                        self.neighbours.restart();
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
                    self.free_tx(s);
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
                self.free_tx(s);
                self.counters.tx_frames += 1;
            }
        }
    }

    /// The transmit slot `s` is free again.
    fn free_tx(&mut self, s: u32) {
        self.owner[s as usize] = Owner::Netd;
        self.tx_free.push(s);
        self.answer_slots.retain(|&a| a != s);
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

    /// The next frame for smoltcp: what it must be told of its next hop, if that is due, else
    /// the next received frame (without those that cannot be read, forged sources:
    /// [`forged_source`], echo requests: [`drops_echo_request`], and ARP, which ends here); its
    /// slot is posted again at the next flush.
    fn next_frame(&mut self, sys: &mut impl Sys, now: u64) -> Option<Vec<u8>> {
        // Before anything else, and with no pool or slot too: smoltcp must never miss it.
        if let Some(told) = self.one_hop.next(HOP_MAC, now) {
            return Some(told);
        }
        let pool = self.pool?;
        while let Some(f) = self.rx_ready.pop_front() {
            self.rx_repost.push(f.slot);
            let mut bytes = vec![0u8; usize::from(f.len)];
            let at = u64::from(f.slot * SLOT_SIZE) + HDR_LEN as u64;
            let read = sys.pool_read(pool, at, &mut bytes).is_ok();
            if read && frames::is_arp(&bytes) {
                self.counters.rx_frames += 1;
                if self.arp_in(&bytes, now) {
                    // What waited for this answer goes before anything smoltcp sends now.
                    self.send_waiting(sys, now);
                }
                continue;
            }
            if read
                && !forged_source(&bytes, &self.own)
                && !drops_echo_request(&bytes, self.answer_ping, &self.broadcasts)
                && self.broadcast_in(&mut bytes)
            {
                self.counters.rx_frames += 1;
                return Some(bytes);
            }
            self.counters.rx_dropped += 1;
        }
        None
    }

    /// Hands on a packet to the network's broadcast address as one to 255.255.255.255; `false`
    /// for one that claims to come from it (module docs).
    fn broadcast_in(&self, frame: &mut [u8]) -> bool {
        let Some((src, dst)) = frames::addresses(frame) else {
            return true;
        };
        if self.broadcasts.contains(&src) {
            return false;
        }
        if dst != EVERY_ADDRESS && self.broadcasts.contains(&dst) {
            frames::to_all_ones(frame);
        }
        true
    }

    /// An ARP frame from the wire: a request for our address is answered, an answer to an ask
    /// of ours is taken, anything else is ignored. Whether it left something to send.
    fn arp_in(&mut self, frame: &[u8], now: u64) -> bool {
        let (Some(arp), Some(net), Some(own)) = (Arp::read(frame), self.neighbours.net(), self.mac)
        else {
            return false;
        };
        let to_us = frame[..6] == own || frame[..6] == EVERYONE;
        if !to_us || arp.to != net.addr || !frames::machine(arp.mac, own) || arp.mac == HOP_MAC {
            return false;
        }
        if !arp.request {
            return self.neighbours.answer(arp.from, arp.mac, now);
        }
        let asker = (arp.mac, arp.from);
        let from_net = net.has(arp.from) && arp.from != net.addr && !net.is_broadcast(arp.from);
        let queued = (from_net || arp.from == [0; 4])
            && self.answers.len() < ANSWERS_MAX
            && !self.answers.contains(&asker);
        if queued {
            self.answers.push_back(asker);
        }
        queued
    }

    /// Sends a frame of `len` bytes that smoltcp makes with `f`, to where its next hop really
    /// is, or keeps it until that is known; `owners` tells whose it is then.
    fn send_frame<R>(
        &mut self,
        sys: &mut impl Sys,
        owners: Owners,
        now: u64,
        len: usize,
        f: impl FnOnce(&mut [u8]) -> R,
    ) -> R {
        let mut frame = vec![0u8; len];
        let r = f(&mut frame);
        if frames::is_arp(&frame) {
            // smoltcp never asks (`crate::onehop`). If it ever did it is told again, and its
            // made-up next hop stays off the wire.
            self.one_hop.renew();
            return r;
        }
        if frame.get(..6) == Some(&HOP_MAC[..]) {
            let route = match frames::addresses(&frame) {
                Some((_, dst)) => self.neighbours.route(dst, now),
                None => Route::Nowhere,
            };
            match route {
                Route::Send(mac) => frame[..6].copy_from_slice(&mac),
                Route::Hold(hop) => {
                    let share = owners(frames::flow(&frame));
                    self.neighbours.hold(hop, share, frame, now);
                    return r;
                }
                Route::Nowhere => {
                    self.counters.tx_dropped += 1;
                    return r;
                }
            }
        }
        self.put(sys, &frame);
        r
    }

    /// Whether smoltcp would get a transmit token now.
    pub fn can_transmit(&self) -> bool {
        self.phase == Phase::Ready && !self.tx_free.is_empty()
    }

    /// Writes `frame` into a free transmit slot and queues it: the slot. With none free, or a
    /// frame of no length to send, it is dropped and counted.
    fn put(&mut self, sys: &mut impl Sys, frame: &[u8]) -> Option<u32> {
        let slot = match (self.pool, frame.len()) {
            (Some(pool), MIN_FRAME..=MAX_FRAME) if self.phase == Phase::Ready => {
                self.tx_free.pop().map(|s| (pool, s))
            }
            _ => None,
        };
        let Some((pool, slot)) = slot else {
            self.counters.tx_dropped += 1;
            return None;
        };
        // The header bytes are zeros: no offloads (spec §5.1).
        let mut buf = vec![0u8; HDR_LEN + frame.len()];
        buf[HDR_LEN..].copy_from_slice(frame);
        if sys
            .pool_write(pool, u64::from(slot * SLOT_SIZE), &buf)
            .is_err()
        {
            self.tx_free.push(slot);
            self.counters.tx_dropped += 1;
            return None;
        }
        self.tx_queued.push(Frame {
            slot,
            // At most MAX_FRAME: fits.
            len: frame.len() as u16,
        });
        Some(slot)
    }

    /// smoltcp's view of this device for one poll. `owners` tells whose a packet is that has to
    /// wait for its next hop.
    pub fn phy<'a, S: Sys>(&'a mut self, sys: &'a mut S, owners: Owners<'a>) -> Phy<'a, S> {
        Phy {
            dev: self,
            sys,
            owners,
        }
    }
}

/// 255.255.255.255.
const EVERY_ADDRESS: Ipv4 = [0xff; 4];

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
    owners: Owners<'a>,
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

/// A frame to send, routed when consumed: written into a free slot, or kept.
pub struct TxToken<'a, S: Sys> {
    dev: &'a mut NetDevice,
    sys: &'a mut S,
    owners: Owners<'a>,
    now: u64,
}

impl<S: Sys> phy::TxToken for TxToken<'_, S> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        self.dev.send_frame(self.sys, self.owners, self.now, len, f)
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

    fn receive(&mut self, at: Instant) -> Option<(RxToken, TxToken<'_, S>)> {
        let now = ns(at);
        let bytes = self.dev.next_frame(self.sys, now)?;
        Some((
            RxToken(bytes),
            TxToken {
                dev: self.dev,
                sys: self.sys,
                owners: self.owners,
                now,
            },
        ))
    }

    fn transmit(&mut self, at: Instant) -> Option<TxToken<'_, S>> {
        if !self.dev.can_transmit() {
            return None;
        }
        Some(TxToken {
            dev: self.dev,
            sys: self.sys,
            owners: self.owners,
            now: ns(at),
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
    use crate::frames::Flow;
    use crate::neigh::Share;
    use crate::sys::Fake;

    /// Every packet is `netd`'s own.
    pub const NETD: fn(Flow) -> Share = |_| Share::Netd;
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
        let (rx, _) = dev.phy(&mut fake, &NETD).receive(T0).expect("a frame");
        let got = rx.consume(|b| b.to_vec());
        assert_eq!(got, frame);
        assert!(dev.phy(&mut fake, &NETD).receive(T0).is_none());
        dev.flush(&mut fake);
        assert_eq!(posted(&fake, CONN, mark), [3]);
        assert_eq!(dev.counters().rx_frames, 1);
        // A frame too short to be one is dropped and its slot posted again at once.
        let mark = fake.sent.len();
        dev.message(&received(&[(5, 13)]), 0);
        assert!(dev.phy(&mut fake, &NETD).receive(T0).is_none());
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
        assert!(dev.phy(&mut fake, &NETD).transmit(T0).is_none());
        dev.gone(&mut fake);
        bring_up(&mut dev, &mut fake, CONN, 0);
        let pool = fake.pools_made.last().unwrap().0;
        let tx_slots = (SLOTS - RX_SLOTS) as usize;
        for i in 0..tx_slots {
            let mut phy = dev.phy(&mut fake, &NETD);
            let tx = phy.transmit(T0).expect("a free slot");
            tx.consume(60, |b| b.fill(i as u8));
        }
        assert!(dev.phy(&mut fake, &NETD).transmit(T0).is_none());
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
        assert!(dev.phy(&mut fake, &NETD).transmit(T0).is_none());
        dev.message(&sent(&[first]), 0);
        assert!(dev.phy(&mut fake, &NETD).transmit(T0).is_some());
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
        while let Some(tx) = dev.phy(&mut fake, &NETD).transmit(T0) {
            tx.consume(60, |_| ());
            free += 1;
        }
        assert_eq!(free, tx_slots);
        // A token that finds no slot (taken by the receive token's reply) drops the frame.
        let before = dev.counters().tx_dropped;
        dev.put(&mut fake, &[0; 60]);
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
        dev.phy(&mut fake, &NETD)
            .transmit(T0)
            .unwrap()
            .consume(60, |_| ());
        dev.gone(&mut fake);
        assert_eq!(dev.phase(), Phase::Gone);
        assert!(fake.closed.contains(&CONN) && fake.closed.contains(&old));
        let touched = fake.pool_access.len();
        assert!(dev.phy(&mut fake, &NETD).receive(T0).is_none());
        assert!(dev.phy(&mut fake, &NETD).transmit(T0).is_none());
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
        let mut phy = dev.phy(&mut fake, &NETD);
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
        while let Some(tx) = dev.phy(&mut fake, &NETD).transmit(T0) {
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
        dev.phy(&mut fake, &NETD)
            .transmit(T0)
            .unwrap()
            .consume(60, |_| ());
        dev.flush(&mut fake);
        let (first, _, _) = last(&fake, CONN, netdev::TRANSMIT);
        let slot = transmitted(&fake, CONN, 0)[0].slot;
        dev.message(&sent(&[slot]), 0);
        // The same slot goes out again, under a newer `Transmit`.
        let mark = fake.sent.len();
        dev.phy(&mut fake, &NETD)
            .transmit(T0)
            .unwrap()
            .consume(60, |_| ());
        dev.flush(&mut fake);
        assert_eq!(transmitted(&fake, CONN, mark)[0].slot, slot);
        let before = dev.counters().tx_dropped;
        dev.message(
            &status_reply(&first, sumi_proto::from_error(sumi_abi::Error::Invalid)),
            0,
        );
        assert_eq!(dev.counters().tx_dropped, before);
        let mut free = Vec::new();
        while let Some(tx) = dev.phy(&mut fake, &NETD).transmit(T0) {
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
        assert!(dev.phy(&mut fake, &NETD).transmit(T0).is_none());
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
        assert!(dev.phy(&mut fake, &NETD).transmit(T0).is_none());
    }

    const OUR: Ipv4 = [10, 0, 2, 15];
    const PEER: Ipv4 = [10, 0, 2, 2];
    const PEER_MAC: Mac = [0x52, 0x54, 0, 0, 0, 2];

    /// A device that is up, on 10.0.2.15/24 with the gateway 10.0.2.2, its receive slots
    /// posted.
    fn on_net() -> (NetDevice, Fake, u64) {
        let (mut dev, mut fake) = (NetDevice::new(), Fake::default());
        bring_up(&mut dev, &mut fake, CONN, 0);
        dev.set_applied(Some(&Applied {
            addr: OUR,
            prefix: 24,
            gateway: Some(PEER),
            dns: Vec::new(),
            source: crate::iface::Source::Static,
        }));
        dev.flush(&mut fake);
        let pool = dev.pool.unwrap().0;
        (dev, fake, pool)
    }

    /// The driver receives `frame`: what smoltcp gets of it (what it is told of its next hop
    /// left out).
    fn receive(dev: &mut NetDevice, fake: &mut Fake, pool: u64, frame: &[u8]) -> Option<Vec<u8>> {
        dev.flush(fake);
        deliver(fake, pool, 0, frame);
        dev.message(&received(&[(0, frame.len() as u16)]), 0);
        let mut got = std::iter::from_fn(|| dev.next_frame(fake, 0));
        got.find(|f| Arp::read(f).is_none_or(|a| a.mac != HOP_MAC))
    }

    /// smoltcp sends `frame`.
    fn send(dev: &mut NetDevice, fake: &mut Fake, frame: &[u8]) {
        let tx = dev.phy(fake, &NETD);
        let tx = TxToken {
            dev: tx.dev,
            sys: tx.sys,
            owners: tx.owners,
            now: 0,
        };
        tx.consume(frame.len(), |b| b.copy_from_slice(frame));
    }

    /// The frames sent to the driver from its `from`-th on.
    fn out(dev: &mut NetDevice, fake: &mut Fake, pool: u64, from: usize) -> Vec<Vec<u8>> {
        dev.send_waiting(fake, 0);
        dev.flush(fake);
        let frames = transmitted(fake, CONN, 0);
        let bytes = |f: &Frame| {
            let at = (f.slot * SLOT_SIZE) as usize + HDR_LEN;
            fake.pools[&pool][at..at + usize::from(f.len)].to_vec()
        };
        frames[from..].iter().map(bytes).collect()
    }

    /// A UDP packet, its Ethernet destination `to`.
    fn packet(to: Mac, src: Ipv4, dst: Ipv4) -> Vec<u8> {
        let mut f = vec![0u8; 42];
        f[..6].copy_from_slice(&to);
        f[12] = 8;
        f[14] = 0x45;
        f[23] = 17;
        f[26..30].copy_from_slice(&src);
        f[30..34].copy_from_slice(&dst);
        f
    }

    fn arp(request: bool, mac: Mac, from: Ipv4, to: Ipv4) -> Arp {
        Arp {
            request,
            mac,
            from,
            to,
        }
    }

    /// Requests for our address are answered, a probe from 0.0.0.0 too, to the machine that
    /// asked; never to an address that is not one machine's, nor for another address.
    #[test]
    fn arp_requests_for_us_are_answered() {
        for from in [PEER, [0; 4]] {
            for to in [MAC, EVERYONE] {
                let (mut dev, mut fake, pool) = on_net();
                let ask = arp(true, PEER_MAC, from, OUR).frame(to);
                assert_eq!(receive(&mut dev, &mut fake, pool, &ask), None);
                let answer = arp(false, MAC, OUR, from).frame(PEER_MAC);
                assert_eq!(out(&mut dev, &mut fake, pool, 0), [answer]);
            }
        }
        let multicast = [1, 0, 0x5e, 0, 0, 1];
        for (mac, from, target, to) in [
            (EVERYONE, PEER, OUR, MAC),
            (multicast, PEER, OUR, MAC),
            ([0; 6], PEER, OUR, MAC),
            (MAC, PEER, OUR, MAC),
            (HOP_MAC, PEER, OUR, MAC),
            (PEER_MAC, OUR, OUR, EVERYONE),
            (PEER_MAC, [10, 0, 2, 255], OUR, MAC),
            (PEER_MAC, [10, 0, 3, 1], OUR, MAC),
            (PEER_MAC, PEER, [10, 0, 2, 16], EVERYONE),
            (PEER_MAC, PEER, OUR, PEER_MAC),
        ] {
            let (mut dev, mut fake, pool) = on_net();
            let ask = arp(true, mac, from, target).frame(to);
            assert_eq!(receive(&mut dev, &mut fake, pool, &ask), None);
            assert!(out(&mut dev, &mut fake, pool, 0).is_empty(), "{ask:?}");
        }
    }

    /// However many ask for our address, answers hold at most four slots at a time; the rest
    /// stay the programs'.
    #[test]
    fn a_flood_of_arp_requests_leaves_the_slots() {
        let (mut dev, mut fake, pool) = on_net();
        for n in 0..200 {
            let ask = arp(true, [2, 0, 0, 0, 1, n], [10, 0, 2, 20 + n], OUR);
            receive(&mut dev, &mut fake, pool, &ask.frame(EVERYONE));
        }
        assert_eq!(out(&mut dev, &mut fake, pool, 0).len(), ANSWERS_MAX);
        assert_eq!(dev.tx_free.len(), (SLOTS - RX_SLOTS) as usize - ANSWERS_MAX);
        assert_eq!(dev.answers.len(), ANSWERS_MAX);
        let slots: Vec<u32> = transmitted(&fake, CONN, 0).iter().map(|f| f.slot).collect();
        dev.message(&sent(&slots), 0);
        assert_eq!(
            out(&mut dev, &mut fake, pool, 4).len(),
            ANSWERS_MAX,
            "the next"
        );
    }

    /// Only an answer from the hop that was asked for, to us, with one machine's address, is
    /// taken.
    #[test]
    fn forged_arp_answers_are_ignored() {
        let (mut dev, mut fake, pool) = on_net();
        send(&mut dev, &mut fake, &packet(HOP_MAC, OUR, [10, 0, 2, 50]));
        let ask = arp(true, MAC, OUR, [10, 0, 2, 50]).frame(EVERYONE);
        assert_eq!(out(&mut dev, &mut fake, pool, 0), [ask]);
        let hop = [10, 0, 2, 50];
        for (mac, from, target, to) in [
            (PEER_MAC, PEER, OUR, MAC),
            (PEER_MAC, OUR, OUR, MAC),
            (PEER_MAC, hop, hop, EVERYONE),
            (PEER_MAC, hop, OUR, PEER_MAC),
            (MAC, hop, OUR, MAC),
            (HOP_MAC, hop, OUR, MAC),
            (EVERYONE, hop, OUR, MAC),
            ([1, 0, 0x5e, 0, 0, 1], hop, OUR, MAC),
            ([0; 6], hop, OUR, MAC),
        ] {
            let answer = arp(false, mac, from, target).frame(to);
            assert_eq!(receive(&mut dev, &mut fake, pool, &answer), None);
            assert!(out(&mut dev, &mut fake, pool, 1).is_empty(), "{answer:?}");
        }
        let answer = arp(false, PEER_MAC, hop, OUR).frame(MAC);
        receive(&mut dev, &mut fake, pool, &answer);
        let mut want = packet(PEER_MAC, OUR, hop);
        want[6..12].copy_from_slice(&MAC);
        assert_eq!(out(&mut dev, &mut fake, pool, 1), [want]);
    }

    /// An ARP request smoltcp should ever make stays here, and smoltcp is told again where its
    /// next hop is.
    #[test]
    fn smoltcps_own_arp_stays_here() {
        let (mut dev, mut fake, pool) = on_net();
        let told = arp(false, HOP_MAC, OUR, OUR).frame(EVERYONE);
        assert_eq!(dev.next_frame(&mut fake, 0), Some(told.clone()));
        assert_eq!(dev.next_frame(&mut fake, 0), None);
        send(
            &mut dev,
            &mut fake,
            &arp(true, MAC, OUR, OUR).frame(EVERYONE),
        );
        assert_eq!(dev.next_frame(&mut fake, 0), Some(told.clone()));
        assert!(out(&mut dev, &mut fake, pool, 0).is_empty());
        // Every 30 s too, without a driver.
        dev.gone(&mut fake);
        assert_eq!(dev.next_frame(&mut fake, 29_999_999_999), None);
        assert_eq!(dev.next_frame(&mut fake, 30_000_000_000), Some(told));
        assert_eq!(dev.next_frame(&mut fake, 30_000_000_000), None);
    }

    /// A packet to the network's broadcast address is handed on as one to 255.255.255.255; the
    /// filters see it as it came: a ping, or one from our own address or from the broadcast
    /// address, is dropped.
    #[test]
    fn broadcasts_are_filtered_as_they_came() {
        const ALL: Ipv4 = [10, 0, 2, 255];
        let (mut dev, mut fake, pool) = on_net();
        let mut got = receive(&mut dev, &mut fake, pool, &packet(EVERYONE, PEER, ALL)).unwrap();
        assert_eq!(got[30..34], EVERY_ADDRESS);
        got[24..26].fill(0);
        assert_eq!(got, packet(EVERYONE, PEER, EVERY_ADDRESS));
        for src in [OUR, ALL, EVERY_ADDRESS] {
            let forged = packet(EVERYONE, src, ALL);
            assert_eq!(receive(&mut dev, &mut fake, pool, &forged), None, "{src:?}");
        }
        let mut ping = packet(EVERYONE, PEER, ALL);
        (ping[23], ping[34]) = (1, 8);
        assert_eq!(receive(&mut dev, &mut fake, pool, &ping), None);
    }
}
