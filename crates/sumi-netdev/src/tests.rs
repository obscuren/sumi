//! `Nic` against a fake virtio-net device that walks the two queues and the pool at the
//! physical addresses the driver gives it, as a device does, over a fake physical memory.

use std::boxed::Box;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::vec;
use std::vec::Vec;

use super::*;
use crate::serve::Outbox;
use sumi_proto::netdev::Frame;

#[repr(C, align(4096))]
struct Page([u8; PAGE]);

const RX_PHYS: u64 = 0x10_0000;
const TX_PHYS: u64 = 0x20_0000;
const POOL_PHYS: u64 = 0x100_0000;
const NEXT: u16 = 1;
const WRITE: u16 = 2;

/// Fake physical memory: leaked 4096-aligned pages at physical addresses.
#[derive(Default)]
struct Mem {
    pages: BTreeMap<u64, *mut u8>,
}

impl Mem {
    fn page(&mut self, phys: u64) -> &'static mut [u8; PAGE] {
        let page = Box::leak(Box::new(Page([0; PAGE])));
        self.pages.insert(phys, page.0.as_mut_ptr());
        &mut page.0
    }

    fn at(&self, phys: u64, len: usize) -> *mut u8 {
        let base = phys & !(PAGE as u64 - 1);
        let ptr = *self
            .pages
            .get(&base)
            .unwrap_or_else(|| panic!("no page at {phys:#x}"));
        let off = (phys - base) as usize;
        assert!(off + len <= PAGE, "{len} bytes at {phys:#x} cross a page");
        // SAFETY: inside a leaked page (checked).
        unsafe { ptr.add(off) }
    }

    fn read<V: Copy>(&self, phys: u64) -> V {
        // SAFETY: inside a live page; single-threaded tests; volatile as the driver's are.
        unsafe { self.at(phys, size_of::<V>()).cast::<V>().read_volatile() }
    }

    fn write<V: Copy>(&self, phys: u64, value: V) {
        // SAFETY: as in `read`.
        unsafe {
            self.at(phys, size_of::<V>())
                .cast::<V>()
                .write_volatile(value)
        }
    }

    fn copy_out(&self, phys: u64, len: usize) -> Vec<u8> {
        (0..len as u64).map(|i| self.read::<u8>(phys + i)).collect()
    }

    fn copy_in(&self, phys: u64, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            self.write(phys + i as u64, *b);
        }
    }
}

/// One queue as the device sees it.
struct DevQueue {
    size: u16,
    desc: u64,
    avail: u64,
    used: u64,
    last_avail: u16,
    used_idx: u16,
}

impl DevQueue {
    fn new(q: &SplitQueue) -> DevQueue {
        DevQueue {
            size: q.size(),
            desc: q.desc_phys(),
            avail: q.avail_phys(),
            used: q.used_phys(),
            last_avail: 0,
            used_idx: 0,
        }
    }

    /// The next published one-buffer chain: its head and buffer.
    fn take(&mut self, mem: &Mem) -> Option<(u16, Buf)> {
        let idx: u16 = mem.read(self.avail + 2);
        if idx == self.last_avail {
            return None;
        }
        let slot = u64::from(self.last_avail % self.size);
        self.last_avail = self.last_avail.wrapping_add(1);
        let head: u16 = mem.read(self.avail + 4 + 2 * slot);
        let at = self.desc + 16 * u64::from(head);
        let flags: u16 = mem.read(at + 12);
        assert_eq!(flags & NEXT, 0, "a net buffer is one descriptor");
        Some((
            head,
            Buf {
                addr: mem.read(at),
                len: mem.read(at + 8),
                write: flags & WRITE != 0,
            },
        ))
    }

    fn complete(&mut self, mem: &Mem, id: u32, len: u32) {
        let slot = u64::from(self.used_idx % self.size);
        mem.write(self.used + 4 + 8 * slot, id);
        mem.write(self.used + 8 + 8 * slot, len);
        self.used_idx = self.used_idx.wrapping_add(1);
        mem.write(self.used + 2, self.used_idx);
    }
}

/// A virtio-net device: receive buffers it holds, frames it has sent.
struct Device {
    rx: DevQueue,
    tx: DevQueue,
    rx_bufs: std::collections::VecDeque<(u16, Buf)>,
    sent: Vec<Vec<u8>>,
}

impl Device {
    /// Fetches newly posted receive buffers.
    fn fetch_rx(&mut self, mem: &Mem) {
        while let Some((head, buf)) = self.rx.take(mem) {
            assert!(buf.write, "receive buffers are device-writable");
            self.rx_bufs.push_back((head, buf));
        }
    }

    /// Receives `frame` into the oldest receive buffer (header zeroed), if there is one.
    fn deliver(&mut self, mem: &Mem, frame: &[u8]) -> bool {
        self.fetch_rx(mem);
        let Some((head, buf)) = self.rx_bufs.pop_front() else {
            return false;
        };
        mem.copy_in(buf.addr, &[0; HDR_LEN]);
        mem.copy_in(buf.addr + HDR_LEN as u64, frame);
        self.rx
            .complete(mem, head.into(), (HDR_LEN + frame.len()) as u32);
        true
    }

    /// Sends every published transmit buffer, checking its header is zero.
    fn send_all(&mut self, mem: &Mem) {
        while let Some((head, buf)) = self.tx.take(mem) {
            assert!(!buf.write, "transmit buffers are device-readable");
            let bytes = mem.copy_out(buf.addr, buf.len as usize);
            assert_eq!(bytes[..HDR_LEN], [0; HDR_LEN], "the header is zeroed");
            self.sent.push(bytes[HDR_LEN..].to_vec());
            self.tx.complete(mem, head.into(), 0);
        }
    }
}

/// The driver's state and its fake device over one memory.
struct Rig {
    mem: Mem,
    nic: Nic<'static, u32>,
    dev: Device,
    events: Vec<Event>,
}

const CONN: u64 = 7;
const MAC: Mac = Mac([0x52, 0x54, 0, 0x12, 0x34, 0x56]);

impl Rig {
    /// A device with queues of `size`, a client, and a pool of `slots` 2048-byte slots.
    fn new(size: u16, slots: u32) -> Rig {
        let mut mem = Mem::default();
        let rx = SplitQueue::new(size, mem.page(RX_PHYS), RX_PHYS);
        let tx = SplitQueue::new(size, mem.page(TX_PHYS), TX_PHYS);
        let dev = Device {
            rx: DevQueue::new(&rx),
            tx: DevQueue::new(&tx),
            rx_bufs: Default::default(),
            sent: Vec::new(),
        };
        let mut nic = Nic::new(rx, tx, MAC, true);
        nic.open(CONN).unwrap();
        let mut rig = Rig {
            mem,
            nic,
            dev,
            events: Vec::new(),
        };
        rig.attach(slots);
        rig
    }

    fn attach(&mut self, slots: u32) {
        let pages = slots.div_ceil(2) as u64;
        // Pages out of order, so slot addresses are not one range.
        let phys: Vec<u64> = (0..pages)
            .map(|i| POOL_PHYS + (pages - 1 - i) * 0x2000)
            .collect();
        for &p in &phys {
            self.mem.page(p);
        }
        let mut release = Vec::new();
        self.nic
            .attach_pool(
                CONN,
                99,
                SLOT_SIZE,
                slots,
                |&vmo| {
                    assert_eq!(vmo, 99);
                    Ok(phys.clone())
                },
                &mut release,
            )
            .unwrap();
        assert!(release.is_empty());
    }

    fn slot_phys(&self, slot: u32) -> u64 {
        self.nic.pool.as_ref().unwrap().slot_phys(slot).unwrap()
    }

    /// Writes `frame` into `slot` after its header room (the client's write).
    fn fill(&self, slot: u32, frame: &[u8]) {
        self.mem
            .copy_in(self.slot_phys(slot) + HDR_LEN as u64, frame);
    }

    fn transmit(&mut self, frames: &[Frame]) -> Result<(), Status> {
        let phys: Vec<(u32, u64)> = frames
            .iter()
            .filter_map(|f| Some((f.slot, self.nic.pool.as_ref()?.slot_phys(f.slot)?)))
            .collect();
        // The client zeroes the headers (as `netd` will) before it sends.
        for &(_, at) in &phys {
            self.mem.copy_in(at, &[0; HDR_LEN]);
        }
        self.nic.transmit(CONN, frames)
    }

    /// Pumps, lets the device fetch and send, and completes.
    fn turn(&mut self) {
        self.nic.pump();
        self.dev.fetch_rx(&self.mem);
        self.dev.send_all(&self.mem);
        self.nic.complete(&mut self.events);
        self.deliver_events();
    }

    /// Hands the waiting events' slots to the client, as sending them does.
    fn deliver_events(&mut self) {
        for e in &self.events {
            self.nic.delivered(e);
        }
    }

    fn received(&mut self) -> Vec<Frame> {
        let mut out = Vec::new();
        self.events.retain(|e| match e {
            Event::Received(f) => {
                out.extend_from_slice(f);
                false
            }
            _ => true,
        });
        out
    }

    fn sent_slots(&mut self) -> Vec<u32> {
        let mut out = Vec::new();
        self.events.retain(|e| match e {
            Event::Sent(s) => {
                out.extend_from_slice(s);
                false
            }
            _ => true,
        });
        out
    }
}

fn frame(n: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| n.wrapping_add(i as u8)).collect()
}

#[test]
fn negotiate_requires_version_1_and_keeps_only_three_bits() {
    assert_eq!(negotiate(!0), Some(F_VERSION_1 | F_MAC | F_STATUS));
    assert_eq!(negotiate(F_MAC | F_STATUS), None);
    assert_eq!(negotiate(F_VERSION_1), Some(F_VERSION_1));
    // Mergeable buffers (15), checksum (0), control queue (17) are refused.
    assert_eq!(
        negotiate(F_VERSION_1 | 1 << 15 | 1 | 1 << 17),
        Some(F_VERSION_1)
    );
}

#[test]
fn config_reads_mac_and_link() {
    let bytes = [0x52, 0x54, 0, 0x12, 0x34, 0x56, 1, 0];
    let random = [0xff; 6];
    assert_eq!(
        config(F_VERSION_1 | F_MAC | F_STATUS, bytes, random),
        (MAC, true)
    );
    let down = [0x52, 0x54, 0, 0x12, 0x34, 0x56, 0, 0];
    assert_eq!(
        config(F_VERSION_1 | F_MAC | F_STATUS, down, random),
        (MAC, false)
    );
    // No STATUS: the link is up whatever the bytes say.
    assert_eq!(config(F_VERSION_1 | F_MAC, down, random), (MAC, true));
    // No MAC: a local unicast one from the random bytes.
    let (mac, _) = config(F_VERSION_1, bytes, random);
    assert_eq!(mac.0[0] & 0x03, 0x02, "locally administered, unicast");
    assert_eq!(mac.0[1..], [0xff; 5]);
    assert_eq!(std::format!("{MAC}"), "52:54:00:12:34:56");
}

#[test]
fn pool_slots_never_cross_a_page() {
    let pool = Pool::new((), 2048, 5, vec![0x1000, 0x5000, 0x3000]).unwrap();
    assert_eq!(pool.slot_phys(0), Some(0x1000));
    assert_eq!(pool.slot_phys(1), Some(0x1800));
    assert_eq!(pool.slot_phys(2), Some(0x5000));
    assert_eq!(pool.slot_phys(4), Some(0x3000));
    assert_eq!(pool.slot_phys(5), None);
    let bad = from_error(Error::Invalid);
    for size in [1000, 1500, 4097, 3000] {
        assert_eq!(
            Pool::new((), size, 4, vec![0; 4]).err(),
            Some(bad),
            "{size}"
        );
    }
    assert_eq!(Pool::new((), 2048, 0, vec![0]).err(), Some(bad));
    assert_eq!(
        Pool::new((), 2048, MAX_SLOTS + 1, vec![0; 200]).err(),
        Some(bad)
    );
    assert_eq!(
        Pool::new((), 2048, 5, vec![0; 2]).err(),
        Some(bad),
        "pages short"
    );
    assert!(Pool::new((), 4096, 1, vec![0]).is_ok());
}

#[test]
fn frames_round_trip() {
    let mut rig = Rig::new(16, 16);
    for (slot, n) in [(0u32, 1u8), (1, 2), (2, 3)] {
        rig.fill(slot, &frame(n, 60 + slot as usize));
    }
    let frames: Vec<Frame> = (0..3)
        .map(|s| Frame {
            slot: s,
            len: 60 + s as u16,
        })
        .collect();
    rig.transmit(&frames).unwrap();
    assert_eq!(rig.nic.in_flight(), (0, 3));
    rig.turn();
    assert_eq!(rig.dev.sent, vec![frame(1, 60), frame(2, 61), frame(3, 62)]);
    assert_eq!(rig.sent_slots(), vec![0, 1, 2]);
    rig.nic.post_rx(CONN, &[8, 9, 10]).unwrap();
    rig.turn();
    assert!(rig.dev.deliver(&rig.mem, &frame(7, 42)));
    assert!(rig.dev.deliver(&rig.mem, &frame(8, 1514)));
    rig.turn();
    let got = rig.received();
    assert_eq!(
        got,
        vec![Frame { slot: 8, len: 42 }, Frame { slot: 9, len: 1514 }]
    );
    assert_eq!(
        rig.mem.copy_out(rig.slot_phys(9) + HDR_LEN as u64, 1514),
        frame(8, 1514)
    );
    let info = rig.nic.info();
    assert_eq!((info.rx_frames, info.tx_frames, info.rx_dropped), (2, 3, 0));
    assert_eq!(info.mac, MAC.0);
    assert_eq!(info.mtu, 1500);
    // Received slots are the client's again: it may transmit from one.
    rig.transmit(&[Frame { slot: 8, len: 42 }]).unwrap();
}

#[test]
fn slot_ownership_is_enforced() {
    let bad = from_error(Error::Invalid);
    let mut rig = Rig::new(16, 8);
    rig.nic.post_rx(CONN, &[0, 1]).unwrap();
    assert_eq!(rig.nic.post_rx(CONN, &[1]), Err(bad), "already lent");
    assert_eq!(rig.nic.post_rx(CONN, &[8]), Err(bad), "past the pool");
    assert_eq!(
        rig.nic.post_rx(CONN, &[3, 3]),
        Err(bad),
        "twice in one batch"
    );
    assert_eq!(
        rig.transmit(&[Frame { slot: 0, len: 60 }]),
        Err(bad),
        "held by rx"
    );
    for len in [13, 1515] {
        assert_eq!(rig.transmit(&[Frame { slot: 4, len }]), Err(bad), "{len}");
    }
    // A batch whose last entry is bad takes none of its entries.
    assert_eq!(
        rig.transmit(&[Frame { slot: 4, len: 60 }, Frame { slot: 1, len: 60 }]),
        Err(bad)
    );
    assert_eq!(rig.nic.post_rx(CONN, &[4, 5, 0]), Err(bad));
    assert_eq!(rig.nic.in_flight(), (2, 0), "nothing changed");
    rig.transmit(&[Frame { slot: 4, len: 60 }]).unwrap();
    // Another connection is not the client.
    assert_eq!(rig.nic.post_rx(CONN + 1, &[5]), Err(bad));
    // An empty batch, and a second pool.
    assert_eq!(rig.nic.post_rx(CONN, &[]), Err(bad));
    let mut release = Vec::new();
    assert_eq!(
        rig.nic
            .attach_pool(CONN, 1, SLOT_SIZE, 2, |_| Ok(vec![0]), &mut release),
        Err(bad)
    );
    assert_eq!(release, vec![Release::Close(1)], "refused, so closed");
}

/// A refused pool is handed back: closed if it was never pinned (a bad shape, not the client,
/// the pin refused), unpinned and closed if the pin took it but its pages are too few.
#[test]
fn refused_pools_are_released() {
    let bad = from_error(Error::Invalid);
    let mut rig = Rig::new(8, 2);
    let mut nic: Nic<'_, u32> = {
        let rx = SplitQueue::new(8, rig.mem.page(0x30_0000), 0x30_0000);
        let tx = SplitQueue::new(8, rig.mem.page(0x40_0000), 0x40_0000);
        Nic::new(rx, tx, MAC, true)
    };
    let mut release = Vec::new();
    let never = |_: &u32| -> Result<Vec<u64>, Status> { panic!("not pinned") };
    assert_eq!(
        nic.attach_pool(CONN, 1, SLOT_SIZE, 4, never, &mut release),
        Err(bad)
    );
    nic.open(CONN).unwrap();
    assert_eq!(
        nic.attach_pool(CONN, 2, 1000, 4, never, &mut release),
        Err(bad)
    );
    let refused = |_: &u32| Err(from_error(Error::NoMemory));
    assert_eq!(
        nic.attach_pool(CONN, 3, SLOT_SIZE, 4, refused, &mut release),
        Err(from_error(Error::NoMemory))
    );
    let short = |_: &u32| Ok(vec![0x1000]);
    assert_eq!(
        nic.attach_pool(CONN, 4, SLOT_SIZE, 4, short, &mut release),
        Err(bad)
    );
    assert_eq!(
        release,
        vec![
            Release::Close(1),
            Release::Close(2),
            Release::Close(3),
            Release::Unpin(4)
        ]
    );
    assert_eq!(nic.post_rx(CONN, &[0]), Err(bad), "no pool");
    // The rig's own pool is untouched.
    rig.nic.post_rx(CONN, &[0]).unwrap();
}

#[test]
fn rx_beyond_queue_waits_in_order() {
    let mut rig = Rig::new(64, 128);
    let slots: Vec<u32> = (0..100).collect();
    for chunk in slots.chunks(MAX_BATCH) {
        rig.nic.post_rx(CONN, chunk).unwrap();
    }
    rig.turn();
    assert_eq!(rig.dev.rx_bufs.len(), 64, "the queue holds 64");
    let mut got = Vec::new();
    for n in 0..100u8 {
        assert!(rig.dev.deliver(&rig.mem, &frame(n, 60)), "frame {n}");
        rig.turn();
        got.extend(rig.received());
    }
    let order: Vec<u32> = got.iter().map(|f| f.slot).collect();
    assert_eq!(order, slots, "every slot once, in posting order");
    assert!(!rig.dev.deliver(&rig.mem, &frame(0, 60)), "nothing left");
}

#[test]
fn bogus_rx_completions_are_dropped_and_counted() {
    let mut rig = Rig::new(8, 8);
    rig.nic.post_rx(CONN, &[0, 1, 2, 3]).unwrap();
    rig.turn();
    let (h0, _) = rig.dev.rx_bufs.pop_front().unwrap();
    let (h1, _) = rig.dev.rx_bufs.pop_front().unwrap();
    let (h2, _) = rig.dev.rx_bufs.pop_front().unwrap();
    // A head not in flight, a length too short, a length past the slot.
    rig.dev.rx.complete(&rig.mem, 7, 100);
    rig.dev
        .rx
        .complete(&rig.mem, h0.into(), (HDR_LEN + MIN_FRAME - 1) as u32);
    rig.dev.rx.complete(&rig.mem, h1.into(), SLOT_SIZE + 1);
    rig.dev
        .rx
        .complete(&rig.mem, h2.into(), (HDR_LEN + 60) as u32);
    rig.nic.complete(&mut rig.events);
    rig.deliver_events();
    let got = rig.received();
    assert_eq!(got.len(), 1, "only the good frame: {got:?}");
    assert_eq!(rig.nic.info().rx_dropped, 2);
    // The two dropped slots go back to the device, which can fill them.
    rig.turn();
    assert_eq!(rig.dev.rx_bufs.len(), 3);
    assert_eq!(rig.nic.in_flight(), (3, 0));
}

#[test]
fn second_client_is_busy() {
    let mut rig = Rig::new(8, 4);
    assert_eq!(rig.nic.open(CONN + 1), Err(BUSY));
    rig.nic.post_rx(CONN, &[0]).unwrap();
    let mut release = Vec::new();
    assert!(
        rig.nic
            .closed(CONN + 1, || panic!("not the client"), &mut release)
    );
    assert!(release.is_empty());
    assert!(rig.nic.closed(CONN, || true, &mut release));
    assert_eq!(release, vec![Release::Unpin(99)]);
    assert_eq!(rig.nic.open(CONN + 1), Ok(()));
}

#[test]
fn client_close_resets_before_unpin() {
    let mut rig = Rig::new(8, 8);
    rig.nic.post_rx(CONN, &[0, 1]).unwrap();
    rig.fill(2, &frame(1, 60));
    rig.transmit(&[Frame { slot: 2, len: 60 }]).unwrap();
    rig.nic.pump();
    let order = RefCell::new(Vec::new());
    let mut release = Vec::new();
    let done = rig.nic.closed(
        CONN,
        || {
            order.borrow_mut().push("reset");
            true
        },
        &mut release,
    );
    assert!(done);
    order.borrow_mut().extend(release.iter().map(|_| "release"));
    assert_eq!(*order.borrow(), ["reset", "release"]);
    assert_eq!(release, vec![Release::Unpin(99)]);
    assert_eq!(rig.nic.in_flight(), (0, 0));
    // A new client starts with no pool, on fresh queues.
    rig.nic.open(CONN).unwrap();
    assert_eq!(rig.nic.post_rx(CONN, &[0]), Err(from_error(Error::Invalid)));
    rig.dev.rx = DevQueue::new(&rig.nic.rx);
    rig.dev.tx = DevQueue::new(&rig.nic.tx);
    rig.dev.rx_bufs.clear();
    rig.attach(4);
    rig.nic.post_rx(CONN, &[3]).unwrap();
    rig.turn();
    assert!(rig.dev.deliver(&rig.mem, &frame(5, 64)));
    rig.turn();
    assert_eq!(rig.received(), vec![Frame { slot: 3, len: 64 }]);
}

/// A reset that does not finish gives nothing back: the pool stays pinned (the driver then
/// exits and the DMA object's quarantine covers it), and the client and its slots stay.
#[test]
fn failed_reset_keeps_the_pool() {
    let mut rig = Rig::new(8, 8);
    rig.nic.post_rx(CONN, &[0, 1]).unwrap();
    rig.fill(2, &frame(1, 60));
    rig.transmit(&[Frame { slot: 2, len: 60 }]).unwrap();
    rig.nic.pump();
    let mut release = Vec::new();
    assert!(!rig.nic.closed(CONN, || false, &mut release));
    assert!(release.is_empty());
    assert_eq!(rig.nic.in_flight(), (2, 1));
    assert_eq!(rig.nic.open(CONN + 1), Err(BUSY));
}

/// A slot the device finished is the client's only once the event carrying it was sent: a
/// client that stops reading its channel cannot hand the same slot back again and again, so
/// the driver's waiting events stay bounded by the pool (quality review, Task 2).
#[test]
fn a_slot_is_the_clients_only_once_its_event_is_sent() {
    let bad = from_error(Error::Invalid);
    let mut rig = Rig::new(16, 8);
    rig.transmit(&[Frame { slot: 4, len: 60 }]).unwrap();
    rig.nic.post_rx(CONN, &[0]).unwrap();
    rig.nic.pump();
    rig.dev.fetch_rx(&rig.mem);
    rig.dev.send_all(&rig.mem);
    rig.dev.deliver(&rig.mem, &[0x42; 60]);
    let mut out = Outbox::default();
    rig.nic.complete(&mut rig.events);
    out.push(&mut rig.events);
    assert_eq!(out.len(), 2, "a Received and a Sent wait");
    // The client's channel is full: nothing is sent, so neither slot is the client's yet.
    assert!(!out.flush(|_| Err(Error::ShouldWait), |e| rig.nic.delivered(e)));
    assert_eq!(
        rig.transmit(&[Frame { slot: 4, len: 60 }]),
        Err(bad),
        "sent, not told"
    );
    assert_eq!(rig.nic.post_rx(CONN, &[0]), Err(bad), "received, not told");
    assert_eq!(
        rig.nic.in_flight(),
        (0, 0),
        "both are on their way, in no queue"
    );
    // Once the events are sent, the client holds both again.
    assert!(out.flush(|_| Ok(()), |e| rig.nic.delivered(e)));
    rig.transmit(&[Frame { slot: 4, len: 60 }]).unwrap();
    rig.nic.post_rx(CONN, &[0]).unwrap();
}

#[test]
fn link_changes_are_events_once() {
    let mut rig = Rig::new(8, 2);
    let mut events = Vec::new();
    rig.nic.link(true, &mut events);
    assert!(events.is_empty());
    rig.nic.link(false, &mut events);
    rig.nic.link(false, &mut events);
    assert_eq!(events, vec![Event::Link(false)]);
    assert!(!rig.nic.info().link_up);
}

/// xorshift64*: deterministic, so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn random_traffic_never_panics_and_releases_everything() {
    let mut rng = Rng(0x5eed_1234);
    let mut rig = Rig::new(16, 32);
    let mut released = 0;
    let mut pools = 1;
    let mut out = Outbox::default();
    for _ in 0..10_000 {
        match rng.below(9) {
            0 | 1 => {
                let n = 1 + rng.below(6) as usize;
                let slots: Vec<u32> = (0..n).map(|_| rng.below(34) as u32).collect();
                let _ = rig.nic.post_rx(CONN, &slots);
            }
            2 | 3 => {
                let n = 1 + rng.below(4) as usize;
                let frames: Vec<Frame> = (0..n)
                    .map(|_| Frame {
                        slot: rng.below(34) as u32,
                        len: rng.below(1600) as u16,
                    })
                    .collect();
                let _ = rig.transmit(&frames);
            }
            4 => {
                rig.nic.pump();
                rig.dev.fetch_rx(&rig.mem);
                rig.dev.send_all(&rig.mem);
            }
            5 => {
                // The device completes something, rightly or not.
                if let Some((head, _)) = rig.dev.rx_bufs.pop_front() {
                    let id = if rng.below(5) == 0 {
                        rng.below(40) as u32
                    } else {
                        head.into()
                    };
                    rig.dev.rx.complete(&rig.mem, id, rng.below(2200) as u32);
                }
            }
            6 => {
                rig.nic.complete(&mut rig.events);
                out.push(&mut rig.events);
            }
            // The client reads its channel, or does not.
            7 => {
                let full = rng.below(2) == 0;
                out.flush(
                    |_| if full { Err(Error::ShouldWait) } else { Ok(()) },
                    |e| rig.nic.delivered(e),
                );
            }
            _ => {
                if rng.below(50) == 0 {
                    let mut release = Vec::new();
                    assert!(rig.nic.closed(CONN, || true, &mut release));
                    out.clear();
                    released += release.len();
                    rig.nic.open(CONN).unwrap();
                    rig.dev.rx = DevQueue::new(&rig.nic.rx);
                    rig.dev.tx = DevQueue::new(&rig.nic.tx);
                    rig.dev.rx_bufs.clear();
                    rig.attach(32);
                    pools += 1;
                }
            }
        }
        // A slot is in at most one waiting event, and every event carries one: the waiting
        // events never outnumber the pool's 32 slots (plus one `Link`).
        assert!(out.len() <= 33, "{} events wait", out.len());
    }
    let mut release = Vec::new();
    assert!(rig.nic.closed(CONN, || true, &mut release));
    released += release.len();
    assert_eq!(released, pools, "every pool given back exactly once");
}

#[test]
fn arp_request_and_reply() {
    let req = arp::request(MAC, [10, 0, 2, 15], [10, 0, 2, 2]);
    assert_eq!(req.len(), 42);
    assert_eq!(req[..6], [0xff; 6]);
    assert_eq!(req[6..12], MAC.0);
    assert_eq!(req[12..14], [0x08, 0x06]);
    assert_eq!(req[20..22], [0, 1]);
    assert_eq!(req[28..32], [10, 0, 2, 15]);
    assert_eq!(req[38..42], [10, 0, 2, 2]);
    let router = Mac([0x52, 0x55, 0x0a, 0, 2, 2]);
    let mut reply = req;
    reply[0..6].copy_from_slice(&MAC.0);
    reply[6..12].copy_from_slice(&router.0);
    reply[20..22].copy_from_slice(&[0, 2]);
    reply[22..28].copy_from_slice(&router.0);
    reply[28..32].copy_from_slice(&[10, 0, 2, 2]);
    reply[32..38].copy_from_slice(&MAC.0);
    reply[38..42].copy_from_slice(&[10, 0, 2, 15]);
    assert_eq!(arp::parse_reply(&reply), Some((router, [10, 0, 2, 2])));
    let mut padded = reply.to_vec();
    padded.resize(60, 0);
    assert_eq!(arp::parse_reply(&padded), Some((router, [10, 0, 2, 2])));
    assert_eq!(arp::parse_reply(&req), None, "a request");
    let mut ipv4 = reply;
    ipv4[12..14].copy_from_slice(&[0x08, 0x00]);
    assert_eq!(arp::parse_reply(&ipv4), None, "not ARP");
    for len in 0..42 {
        assert_eq!(arp::parse_reply(&reply[..len]), None, "{len} bytes");
    }
}

/// A request message: `body` encoded, `txid` set.
fn msg(txid: u32, encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut b = vec![0u8; 1024];
    let n = encode(&mut b).unwrap();
    b.truncate(n);
    sumi_proto::header::set_txid(&mut b, txid).unwrap();
    b
}

fn status_of(reply: &[u8]) -> (u32, Status) {
    let h = sumi_proto::header::Header::decode(reply).unwrap();
    (h.txid, h.status)
}

/// The protocol over `Nic`: each request's reply carries its txid and status; the pool's
/// handle is taken only by `AttachPool`; stray handles and refused pools are released.
#[test]
fn requests_map_to_the_nic() {
    use sumi_proto::netdev::{AttachPool, GetInfo, Info, PostRx, Transmit};
    use sumi_proto::{BAD_MESSAGE, UNSUPPORTED};
    let bad = from_error(Error::Invalid);
    let mut rig = Rig::new(8, 2);
    // A second client on a fresh device.
    let mut nic: Nic<'_, u32> = {
        let rx = SplitQueue::new(8, rig.mem.page(0x30_0000), 0x30_0000);
        let tx = SplitQueue::new(8, rig.mem.page(0x40_0000), 0x40_0000);
        Nic::new(rx, tx, MAC, false)
    };
    nic.open(CONN).unwrap();
    let mut release = Vec::new();
    let pages = |_: &u32| Ok(vec![0x5000, 0x6000]);
    // GetInfo.
    let reply = serve::request(
        &mut nic,
        CONN,
        &msg(5, |b| GetInfo.encode(b)),
        vec![],
        pages,
        &mut release,
    )
    .unwrap();
    let info = Info::decode(&{
        let mut r = reply.clone();
        sumi_proto::header::set_txid(&mut r, 0).unwrap();
        r
    })
    .unwrap();
    assert_eq!((info.mac, info.mtu, info.link_up), (MAC.0, 1500, false));
    assert_eq!(status_of(&reply).0, 5);
    // AttachPool without its handle, with two, then right.
    let attach = msg(6, |b| {
        AttachPool {
            slot_size: 2048,
            slots: 4,
        }
        .encode(b)
    });
    let r = serve::request(&mut nic, CONN, &attach, vec![], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (6, BAD_MESSAGE));
    let r = serve::request(&mut nic, CONN, &attach, vec![7, 8], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (6, BAD_MESSAGE));
    assert_eq!(release, vec![Release::Close(7), Release::Close(8)]);
    release.clear();
    let r = serve::request(&mut nic, CONN, &attach, vec![9], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (6, 0));
    assert!(release.is_empty(), "the pool is kept");
    // PostRx and Transmit, good and bad.
    let post = msg(7, |b| PostRx { slots: vec![0, 1] }.encode(b));
    let r = serve::request(&mut nic, CONN, &post, vec![], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (7, 0));
    let r = serve::request(&mut nic, CONN, &post, vec![], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (7, bad), "already lent");
    let send = msg(8, |b| {
        Transmit {
            frames: vec![Frame { slot: 2, len: 60 }],
        }
        .encode(b)
    });
    let r = serve::request(&mut nic, CONN, &send, vec![], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (8, 0));
    // A handle on a message that takes none is released.
    let r = serve::request(&mut nic, CONN, &send, vec![11], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (8, BAD_MESSAGE));
    assert_eq!(release, vec![Release::Close(11)]);
    // An unknown ordinal, and bytes that are no message (shed: no reply).
    let mut other = msg(9, |b| GetInfo.encode(b));
    other[4..8].copy_from_slice(&0x1650u32.to_le_bytes());
    let r = serve::request(&mut nic, CONN, &other, vec![], pages, &mut release).unwrap();
    assert_eq!(status_of(&r), (9, UNSUPPORTED));
    release.clear();
    assert_eq!(
        serve::request(&mut nic, CONN, &[1, 2, 3], vec![12], pages, &mut release),
        None
    );
    assert_eq!(release, vec![Release::Close(12)]);
    // A message with `txid` 0 is an event's shape, not a request: shed, its handle released.
    release.clear();
    let mut event_shaped = msg(10, |b| GetInfo.encode(b));
    event_shaped[0..4].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        serve::request(&mut nic, CONN, &event_shaped, vec![13], pages, &mut release),
        None
    );
    assert_eq!(release, vec![Release::Close(13)]);
    let _ = rig.nic.info();
}

/// Events wait in order until the channel takes them; a `Link` replaces a waiting one; the
/// client gone forgets them.
#[test]
fn outbox_keeps_order_until_sent() {
    use sumi_proto::netdev::{Link, Received, Sent};
    let mut out = serve::Outbox::default();
    let mut events = vec![
        Event::Received(vec![Frame { slot: 1, len: 60 }]),
        Event::Link(false),
        Event::Sent(vec![3, 4]),
    ];
    out.push(&mut events);
    assert!(events.is_empty());
    out.push(&mut vec![Event::Link(true)]);
    assert_eq!(out.len(), 3, "the newer link replaced the older");
    // The channel takes one, then is full.
    let mut sent = Vec::new();
    let mut room = 1;
    let mut delivered = Vec::new();
    assert!(!out.flush(
        |m| {
            if room == 0 {
                return Err(Error::ShouldWait);
            }
            room -= 1;
            sent.push(m.to_vec());
            Ok(())
        },
        |e| delivered.push(e.clone()),
    ));
    assert_eq!(out.len(), 2);
    assert_eq!(delivered.len(), 1, "only a sent event is delivered");
    assert!(out.flush(
        |m| {
            sent.push(m.to_vec());
            Ok(())
        },
        |e| delivered.push(e.clone()),
    ));
    assert_eq!(delivered.len(), 3);
    assert_eq!(
        Received::decode(&sent[0]).unwrap().frames,
        vec![Frame { slot: 1, len: 60 }]
    );
    assert_eq!(Sent::decode(&sent[1]).unwrap().slots, vec![3, 4]);
    assert!(Link::decode(&sent[2]).unwrap().up);
    // The client gone: forgotten.
    out.push(&mut vec![Event::Sent(vec![5])]);
    assert!(out.flush(|_| Err(Error::PeerClosed), |_| panic!("not sent")));
    assert!(out.is_empty());
}

/// Opens: the node on `outgoing` only with `NODE`; the client only through a node connection,
/// one at a time; anything else refused.
#[test]
fn opens_take_one_client_through_the_node() {
    use sumi_proto::{NOT_FOUND, UNAVAILABLE, UNSUPPORTED, dir, kind};
    let mut rig = Rig::new(8, 2);
    let mut nic: Nic<'_, u32> = {
        let rx = SplitQueue::new(8, rig.mem.page(0x30_0000), 0x30_0000);
        let tx = SplitQueue::new(8, rig.mem.page(0x40_0000), 0x40_0000);
        Nic::new(rx, tx, MAC, true)
    };
    let mut opens = serve::Opens::default();
    assert_eq!(
        opens.open(&mut nic, None, 1, "net", dir::NODE),
        Ok(kind::SERVICE)
    );
    assert_eq!(opens.open(&mut nic, None, 2, "net", 0), Err(UNSUPPORTED));
    assert_eq!(
        opens.open(&mut nic, None, 2, "blk", dir::NODE),
        Err(NOT_FOUND)
    );
    assert_eq!(opens.open(&mut nic, Some(1), 3, "x", 0), Err(NOT_FOUND));
    assert_eq!(
        opens.open(&mut nic, Some(1), 3, "", dir::NODE),
        Err(from_error(Error::AccessDenied))
    );
    assert_eq!(opens.open(&mut nic, Some(9), 3, "", 0), Err(UNAVAILABLE));
    assert_eq!(opens.open(&mut nic, Some(1), 3, "", 0), Ok(kind::SERVICE));
    assert_eq!(opens.open(&mut nic, Some(1), 4, "", 0), Err(BUSY));
    // A client is not a node: nothing opens through it.
    assert_eq!(opens.open(&mut nic, Some(3), 5, "", 0), Err(UNAVAILABLE));
    let mut release = Vec::new();
    opens.closed(3);
    assert!(nic.closed(3, || true, &mut release));
    assert_eq!(opens.open(&mut nic, Some(1), 4, "", 0), Ok(kind::SERVICE));
    opens.closed(1);
    assert_eq!(opens.open(&mut nic, Some(1), 6, "", 0), Err(UNAVAILABLE));
    rig.nic.post_rx(CONN, &[0]).unwrap();
}
