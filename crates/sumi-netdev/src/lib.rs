//! The rules of the `virtio-net` driver (phase 11 networking spec §5.1), tested on the host.
//!
//! - **Features:** [`negotiate`] keeps `VERSION_1` (required), `MAC` and `STATUS`, nothing else
//!   (no offloads, no mergeable receive buffers, no control queue).
//! - **Address and link:** [`config`] reads them from the device configuration, or makes a
//!   locally administered MAC from random bytes when the device offers none.
//! - **The pool:** the client lends one memory object of fixed-size slots ([`Pool`]); a slot
//!   never crosses a page, so each is one physically contiguous buffer.
//! - **Who owns a slot:** [`Nic`] keeps one state per slot, so a slot is the client's, waiting
//!   for a queue, or in the device, never two at once (invariant NET3). A request naming a
//!   slot the client does not hold, past the pool, or a frame outside 14–1514 bytes is
//!   `INVALID` as a whole, and changes nothing.
//! - **The device is untrusted** (NET2): a used entry naming no chain in flight is skipped
//!   (by the queue), and a received length below the header plus 14 bytes or above the slot
//!   is dropped and counted, its slot posted again; nothing is delivered that the device did
//!   not plausibly write.
//! - **One client:** a second [`Nic::open`] is `BUSY`. When the client goes, [`Nic::closed`]
//!   resets the device (it stops DMA) before it gives the pool back for unpinning, and gives
//!   nothing back if the reset failed (invariant NET3).
//!
//! Nothing here panics on any input: every index is checked before use.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod arp;
pub mod serve;
#[cfg(test)]
mod tests;

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::fmt;

use sumi_abi::Error;
use sumi_proto::netdev::{Frame, Info, MAX_BATCH};
use sumi_proto::{BUSY, Status, from_error};
use sumi_virtio::F_VERSION_1;
use sumi_virtio::queue::{Buf, MAX_SIZE, PAGE, SplitQueue};

/// The device has a MAC address in its configuration.
pub const F_MAC: u64 = 1 << 5;
/// The device reports its link in its configuration.
pub const F_STATUS: u64 = 1 << 16;
/// `virtio_net_hdr` with `VERSION_1`: 12 bytes before every frame, received or sent.
pub const HDR_LEN: usize = 12;
/// The shortest Ethernet frame accepted (a header alone) and the longest (no VLAN tag).
pub const MIN_FRAME: usize = 14;
pub const MAX_FRAME: usize = 1514;
/// The slot size the driver's clients use, and the most slots a pool may have.
pub const SLOT_SIZE: u32 = 2048;
pub const MAX_SLOTS: u32 = 256;
/// The entries each queue asks for (fewer if the device offers fewer).
pub const QUEUE_SIZE: u16 = 64;
/// The queue indices: receiveq1 and transmitq1.
pub const RX: u16 = 0;
pub const TX: u16 = 1;
/// The bytes of device configuration read: `mac[6]` and `status: u16`.
pub const CONFIG_LEN: u32 = 8;
/// `status`'s link bit.
pub const LINK_UP: u16 = 1;
/// The MTU reported to the client.
pub const MTU: u16 = 1500;

const INVALID: Status = from_error(Error::Invalid);

/// The features to accept from those `offered`, or `None` if it is not a modern device.
pub fn negotiate(offered: u64) -> Option<u64> {
    if offered & F_VERSION_1 == 0 {
        return None;
    }
    Some(offered & (F_VERSION_1 | F_MAC | F_STATUS))
}

/// An Ethernet address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mac(pub [u8; 6]);

impl Mac {
    /// A locally administered unicast address made from `random`.
    pub fn local_from(random: [u8; 6]) -> Mac {
        let mut b = random;
        b[0] = (b[0] | 0x02) & !0x01;
        Mac(b)
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5]
        )
    }
}

/// The MAC address and link from the device configuration's first [`CONFIG_LEN`] bytes, as the
/// accepted `features` say they may be read; `random` makes the address when there is none.
pub fn config(features: u64, bytes: [u8; 8], random: [u8; 6]) -> (Mac, bool) {
    let mac = if features & F_MAC != 0 {
        let mut m = [0; 6];
        m.copy_from_slice(&bytes[..6]);
        Mac(m)
    } else {
        Mac::local_from(random)
    };
    let link = features & F_STATUS == 0 || u16::from_le_bytes([bytes[6], bytes[7]]) & LINK_UP != 0;
    (mac, link)
}

/// Whether `slots` slots of `slot_size` bytes make a pool (see [`Pool::new`]).
fn shape_ok(slot_size: u32, slots: u32) -> bool {
    slot_size as usize >= HDR_LEN + MAX_FRAME
        && slot_size as usize <= PAGE
        && (PAGE as u32).is_multiple_of(slot_size)
        && (1..=MAX_SLOTS).contains(&slots)
}

/// The client's pool: `slots` slots of `slot_size` bytes in the object `vmo`, whose pages the
/// device reaches at `pages` (one physical address per page, from the pin).
pub struct Pool<T> {
    vmo: T,
    slot_size: u32,
    slots: u32,
    pages: Vec<u64>,
}

impl<T> Pool<T> {
    /// A pool, or `INVALID` if the slots do not fit: `slot_size` must hold a header and the
    /// longest frame and divide a page (so no slot crosses one), `slots` must be 1 to
    /// [`MAX_SLOTS`], and `pages` must cover them.
    pub fn new(vmo: T, slot_size: u32, slots: u32, pages: Vec<u64>) -> Result<Pool<T>, Status> {
        if !shape_ok(slot_size, slots) {
            return Err(INVALID);
        }
        if !Pool::<()>::covers(slot_size, slots, pages.len()) {
            return Err(INVALID);
        }
        Ok(Pool {
            vmo,
            slot_size,
            slots,
            pages,
        })
    }

    /// Whether `pages` pages hold `slots` slots of `slot_size` (a shape [`shape_ok`] passed).
    fn covers(slot_size: u32, slots: u32, pages: usize) -> bool {
        let per_page = PAGE as u32 / slot_size;
        pages as u64 >= u64::from(slots.div_ceil(per_page))
    }

    /// Where the device reaches slot `slot`, or `None` past the pool.
    pub fn slot_phys(&self, slot: u32) -> Option<u64> {
        if slot >= self.slots {
            return None;
        }
        let per_page = PAGE as u32 / self.slot_size;
        let page = self.pages.get((slot / per_page) as usize)?;
        Some(page + u64::from((slot % per_page) * self.slot_size))
    }

    pub fn slots(&self) -> u32 {
        self.slots
    }

    pub fn slot_size(&self) -> u32 {
        self.slot_size
    }
}

/// A memory object the driver lets go of: closed only, or unpinned (it was pinned for the
/// device) and then closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release<T> {
    Close(T),
    Unpin(T),
}

/// Where a slot is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// The client holds it.
    Client,
    /// Posted for receiving, waiting for room in the receive queue.
    RxWaiting,
    /// In the receive queue.
    InRx,
    /// Filled with a frame of `len` bytes, waiting for room in the transmit queue.
    TxWaiting(u16),
    /// In the transmit queue.
    InTx,
    /// Finished by the device, in a `Received` or `Sent` event on its way to the client: the
    /// client holds it once that event is sent ([`Nic::delivered`]). Until then the client
    /// cannot hand it back, so a slot is in at most one waiting event and a client that stops
    /// reading its channel cannot make the driver's waiting events grow.
    Delivering,
}

/// What the driver tells its client, in batches of at most [`MAX_BATCH`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Received(Vec<Frame>),
    Sent(Vec<u32>),
    Link(bool),
}

/// A device's two queues, its address and link, and its one client's pool and slots.
pub struct Nic<'q, T> {
    rx: SplitQueue<'q>,
    tx: SplitQueue<'q>,
    mac: Mac,
    link_up: bool,
    client: Option<u64>,
    pool: Option<Pool<T>>,
    slots: Vec<Slot>,
    rx_waiting: VecDeque<u32>,
    tx_waiting: VecDeque<u32>,
    /// The slot each queue's descriptor heads carry.
    rx_heads: [Option<u32>; MAX_SIZE as usize],
    tx_heads: [Option<u32>; MAX_SIZE as usize],
    rx_frames: u64,
    tx_frames: u64,
    rx_dropped: u64,
}

impl<'q, T> Nic<'q, T> {
    pub fn new(rx: SplitQueue<'q>, tx: SplitQueue<'q>, mac: Mac, link_up: bool) -> Self {
        Nic {
            rx,
            tx,
            mac,
            link_up,
            client: None,
            pool: None,
            slots: Vec::new(),
            rx_waiting: VecDeque::new(),
            tx_waiting: VecDeque::new(),
            rx_heads: [None; MAX_SIZE as usize],
            tx_heads: [None; MAX_SIZE as usize],
            rx_frames: 0,
            tx_frames: 0,
            rx_dropped: 0,
        }
    }

    /// The queues, for the driver's bring-up (sizes and ring addresses) and its reset.
    pub fn queues(&mut self) -> (&mut SplitQueue<'q>, &mut SplitQueue<'q>) {
        (&mut self.rx, &mut self.tx)
    }

    /// The connection `conn` becomes the client, or `BUSY` while another is.
    pub fn open(&mut self, conn: u64) -> Result<(), Status> {
        if self.client.is_some() {
            return Err(BUSY);
        }
        self.client = Some(conn);
        Ok(())
    }

    fn check_client(&self, conn: u64) -> Result<(), Status> {
        if self.client == Some(conn) {
            Ok(())
        } else {
            Err(INVALID)
        }
    }

    /// The client lends its pool: `pin` pins `vmo` for DMA and gives each page's address. A
    /// refused object goes into `release`: closed, or unpinned first if `pin` took it (its
    /// pages too few for `slots`).
    pub fn attach_pool(
        &mut self,
        conn: u64,
        vmo: T,
        slot_size: u32,
        slots: u32,
        pin: impl FnOnce(&T) -> Result<Vec<u64>, Status>,
        release: &mut Vec<Release<T>>,
    ) -> Result<(), Status> {
        // The shape first, so nothing is pinned for a pool that cannot be.
        let checked = self.check_client(conn).and_then(|()| {
            match self.pool.is_none() && shape_ok(slot_size, slots) {
                true => Ok(()),
                false => Err(INVALID),
            }
        });
        if let Err(s) = checked {
            release.push(Release::Close(vmo));
            return Err(s);
        }
        let pages = match pin(&vmo) {
            Ok(p) => p,
            Err(s) => {
                release.push(Release::Close(vmo));
                return Err(s);
            }
        };
        if !Pool::<()>::covers(slot_size, slots, pages.len()) {
            release.push(Release::Unpin(vmo));
            return Err(INVALID);
        }
        let pool = Pool {
            vmo,
            slot_size,
            slots,
            pages,
        };
        self.slots = alloc::vec![Slot::Client; slots as usize];
        self.pool = Some(pool);
        Ok(())
    }

    /// The state of `slot` if the client holds it.
    fn client_slot(&self, slot: u32) -> Result<usize, Status> {
        let i = slot as usize;
        match self.slots.get(i) {
            Some(Slot::Client) => Ok(i),
            _ => Err(INVALID),
        }
    }

    /// Checks that `slots` are distinct slots the client holds.
    fn check_slots(&self, slots: impl Iterator<Item = u32> + Clone) -> Result<(), Status> {
        if self.pool.is_none() {
            return Err(INVALID);
        }
        for (n, s) in slots.clone().enumerate() {
            self.client_slot(s)?;
            if slots.clone().take(n).any(|t| t == s) {
                return Err(INVALID);
            }
        }
        Ok(())
    }

    /// The client posts empty slots to receive into; they wait in order for room in the queue.
    pub fn post_rx(&mut self, conn: u64, slots: &[u32]) -> Result<(), Status> {
        self.check_client(conn)?;
        if slots.is_empty() || slots.len() > MAX_BATCH {
            return Err(INVALID);
        }
        self.check_slots(slots.iter().copied())?;
        for &s in slots {
            self.slots[s as usize] = Slot::RxWaiting;
            self.rx_waiting.push_back(s);
        }
        Ok(())
    }

    /// The client sends frames. It has written each slot's 12 header bytes (zeros) already, so
    /// the driver only pins the pool and never maps it.
    pub fn transmit(&mut self, conn: u64, frames: &[Frame]) -> Result<(), Status> {
        self.check_client(conn)?;
        if frames.is_empty() || frames.len() > MAX_BATCH {
            return Err(INVALID);
        }
        if frames
            .iter()
            .any(|f| !(MIN_FRAME..=MAX_FRAME).contains(&usize::from(f.len)))
        {
            return Err(INVALID);
        }
        self.check_slots(frames.iter().map(|f| f.slot))?;
        for f in frames {
            self.slots[f.slot as usize] = Slot::TxWaiting(f.len);
            self.tx_waiting.push_back(f.slot);
        }
        Ok(())
    }

    /// Moves waiting slots into the queues as far as they have room, and publishes them.
    /// True if anything was added (the driver then notifies the queues).
    pub fn pump(&mut self) -> bool {
        let Some(pool) = &self.pool else {
            return false;
        };
        let mut added = false;
        let mut rx_added = false;
        while let Some(&s) = self.rx_waiting.front() {
            let Some(addr) = pool.slot_phys(s) else {
                self.rx_waiting.pop_front();
                continue;
            };
            let buf = Buf {
                addr,
                len: pool.slot_size,
                write: true,
            };
            let Some(head) = self.rx.add(&[buf]) else {
                break;
            };
            self.rx_waiting.pop_front();
            self.rx_heads[usize::from(head)] = Some(s);
            self.slots[s as usize] = Slot::InRx;
            rx_added = true;
        }
        if rx_added {
            self.rx.publish();
            added = true;
        }
        let mut tx_added = false;
        while let Some(&s) = self.tx_waiting.front() {
            let (Some(addr), Some(Slot::TxWaiting(len))) =
                (pool.slot_phys(s), self.slots.get(s as usize).copied())
            else {
                self.tx_waiting.pop_front();
                continue;
            };
            let buf = Buf {
                addr,
                len: (HDR_LEN + usize::from(len)) as u32,
                write: false,
            };
            let Some(head) = self.tx.add(&[buf]) else {
                break;
            };
            self.tx_waiting.pop_front();
            self.tx_heads[usize::from(head)] = Some(s);
            self.slots[s as usize] = Slot::InTx;
            tx_added = true;
        }
        if tx_added {
            self.tx.publish();
            added = true;
        }
        added
    }

    /// Takes what the device finished from both queues: received frames for the client (a
    /// bad length dropped, counted, and its slot posted again) and sent slots back to it.
    pub fn complete(&mut self, events: &mut Vec<Event>) {
        let slot_size = self.pool.as_ref().map_or(0, |p| p.slot_size as usize);
        let mut received = Vec::new();
        while let Some((head, len)) = self.rx.take_used() {
            // The split queue hands back only heads it has in flight; a head this side does
            // not know is skipped (not counted: there is no frame to drop).
            let Some(s) = self
                .rx_heads
                .get_mut(usize::from(head))
                .and_then(Option::take)
            else {
                continue;
            };
            let len = len as usize;
            if len < HDR_LEN + MIN_FRAME || len > slot_size {
                self.rx_dropped += 1;
                self.slots[s as usize] = Slot::RxWaiting;
                self.rx_waiting.push_back(s);
                continue;
            }
            self.slots[s as usize] = Slot::Delivering;
            self.rx_frames += 1;
            received.push(Frame {
                slot: s,
                // At most a slot (≤ 4096) minus the header: fits.
                len: (len - HDR_LEN) as u16,
            });
        }
        for batch in received.chunks(MAX_BATCH) {
            events.push(Event::Received(batch.to_vec()));
        }
        let mut sent = Vec::new();
        while let Some((head, _)) = self.tx.take_used() {
            let Some(s) = self
                .tx_heads
                .get_mut(usize::from(head))
                .and_then(Option::take)
            else {
                continue;
            };
            self.slots[s as usize] = Slot::Delivering;
            self.tx_frames += 1;
            sent.push(s);
        }
        for batch in sent.chunks(MAX_BATCH) {
            events.push(Event::Sent(batch.to_vec()));
        }
    }

    /// `event` was sent to the client: the slots it carries are the client's now. A slot not
    /// on its way (an event from before the client closed, which the caller should have
    /// cleared: see [`Nic::closed`]) is left alone.
    pub fn delivered(&mut self, event: &Event) {
        let mut give = |s: u32| {
            if let Some(slot @ Slot::Delivering) = self.slots.get_mut(s as usize) {
                *slot = Slot::Client;
            }
        };
        match event {
            Event::Received(frames) => frames.iter().for_each(|f| give(f.slot)),
            Event::Sent(slots) => slots.iter().copied().for_each(give),
            Event::Link(_) => {}
        }
    }

    /// The client `conn` is gone: `reset` stops the device (no more DMA into the pool) and says
    /// whether it did. If it did not, nothing else happens and this returns false: the pool
    /// stays pinned and the driver exits, so the DMA object's quarantine turns bus mastering off
    /// before the frames go (X9). Otherwise the pool's object goes to `release` (to unpin and
    /// close, [`Release::Unpin`]), every slot is forgotten, both queues are laid out afresh for the next client,
    /// and this returns true. Nothing happens, and true, for a connection that is not the client
    /// (the driver calls this for every closed connection). The caller forgets the events still
    /// waiting for the client ([`serve::Outbox::clear`]) first: their slots are no longer its.
    pub fn closed(
        &mut self,
        conn: u64,
        reset: impl FnOnce() -> bool,
        release: &mut Vec<Release<T>>,
    ) -> bool {
        if self.client != Some(conn) {
            return true;
        }
        if !reset() {
            return false;
        }
        if let Some(pool) = self.pool.take() {
            release.push(Release::Unpin(pool.vmo));
        }
        self.client = None;
        self.slots.clear();
        self.rx_waiting.clear();
        self.tx_waiting.clear();
        self.rx_heads = [None; MAX_SIZE as usize];
        self.tx_heads = [None; MAX_SIZE as usize];
        self.rx.reset();
        self.tx.reset();
        true
    }

    /// The link changed: remembered, and an event for the client if it differs.
    pub fn link(&mut self, up: bool, events: &mut Vec<Event>) {
        if up != self.link_up {
            self.link_up = up;
            events.push(Event::Link(up));
        }
    }

    pub fn info(&self) -> Info {
        Info {
            mac: self.mac.0,
            mtu: MTU,
            link_up: self.link_up,
            rx_frames: self.rx_frames,
            tx_frames: self.tx_frames,
            rx_dropped: self.rx_dropped,
        }
    }

    /// Slots in the device or waiting for it (the driver's `STOP` waits for transmits only).
    pub fn in_flight(&self) -> (usize, usize) {
        let rx = self
            .slots
            .iter()
            .filter(|s| matches!(s, Slot::RxWaiting | Slot::InRx))
            .count();
        let tx = self
            .slots
            .iter()
            .filter(|s| matches!(s, Slot::TxWaiting(_) | Slot::InTx))
            .count();
        (rx, tx)
    }

    pub fn mac(&self) -> Mac {
        self.mac
    }

    pub fn link_up(&self) -> bool {
        self.link_up
    }
}
