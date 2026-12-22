//! `Blk` against a fake virtio-blk device that walks the queue and the header page at the
//! physical addresses the driver gives it, as a device does, over a fake physical memory.

use std::boxed::Box;
use std::collections::BTreeMap;
use std::vec;
use std::vec::Vec;

use super::*;
use sumi_proto::block::{READ, WRITE};

/// A page, aligned as a mapped one is.
#[repr(C, align(4096))]
struct Page([u8; PAGE]);

/// Physical addresses of the queue's page and the header page.
const QUEUE_PHYS: u64 = 0x10_0000;
const HEADERS_PHYS: u64 = 0x20_0000;
/// Where client objects' pages start (placed out of order, so ranges are not contiguous).
const OBJECTS_PHYS: u64 = 0x100_0000;

const INVALID: Status = from_error(Error::Invalid);

/// Fake physical memory: pages at physical addresses, each a leaked 4096-aligned page that the
/// driver may also hold (as the device and the driver share memory).
#[derive(Default)]
struct Mem {
    pages: BTreeMap<u64, *mut u8>,
}

impl Mem {
    /// A new zeroed page at `phys`, also returned for the driver (leaked: tests are short).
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
        assert_eq!(phys % size_of::<V>() as u64, 0, "misaligned");
        // SAFETY: inside a live page, aligned; the tests are single-threaded. Volatile, as the
        // driver's own accesses to shared pages are.
        unsafe { self.at(phys, size_of::<V>()).cast::<V>().read_volatile() }
    }

    fn write<V: Copy>(&self, phys: u64, value: V) {
        assert_eq!(phys % size_of::<V>() as u64, 0, "misaligned");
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

/// How the fake device finishes a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finish {
    Ok,
    /// Status `IOERR`.
    IoErr,
    /// Status `UNSUPP`.
    Unsupp,
    /// Never writes the status byte.
    NoStatus,
    /// Reports one byte less than it wrote.
    Short,
    /// Reports far more than the chain holds.
    Long,
}

/// One request as the device fetched it.
#[derive(Clone, Debug)]
struct Fetched {
    head: u16,
    bufs: Vec<Buf>,
}

/// A virtio-blk device over `disk`.
struct Device {
    size: u16,
    desc: u64,
    avail: u64,
    used: u64,
    last_avail: u16,
    used_idx: u16,
    disk: Vec<u8>,
    flushes: usize,
    /// Fetched, not finished yet.
    pending: Vec<Fetched>,
}

impl Device {
    fn new(size: u16, (desc, avail, used): (u64, u64, u64), sectors: u64) -> Device {
        let mut disk = vec![0u8; (sectors * SECTOR) as usize];
        for (n, s) in disk.chunks_mut(SECTOR as usize).enumerate() {
            s[..4].copy_from_slice(b"SUMI");
            s[4..8].copy_from_slice(&(n as u32).to_le_bytes());
        }
        Device {
            size,
            desc,
            avail,
            used,
            last_avail: 0,
            used_idx: 0,
            disk,
            flushes: 0,
            pending: Vec::new(),
        }
    }

    /// Fetches every newly published chain into `pending`.
    fn fetch(&mut self, mem: &Mem) {
        let n = u64::from(self.size);
        loop {
            let idx: u16 = mem.read(self.avail + 2);
            if idx == self.last_avail {
                return;
            }
            let slot = u64::from(self.last_avail) % n;
            self.last_avail = self.last_avail.wrapping_add(1);
            let head: u16 = mem.read(self.avail + 4 + 2 * slot);
            let mut bufs = Vec::new();
            let mut d = head;
            loop {
                assert!(u64::from(d) < n, "descriptor {d} out of range");
                assert!(bufs.len() < self.size.into(), "chain loops");
                let at = self.desc + 16 * u64::from(d);
                let flags: u16 = mem.read(at + 12);
                bufs.push(Buf {
                    addr: mem.read(at),
                    len: mem.read(at + 8),
                    write: flags & 2 != 0,
                });
                if flags & 1 == 0 {
                    break;
                }
                d = mem.read(at + 14);
            }
            assert!(
                self.pending.iter().all(|f| f.head != head),
                "head {head} published twice"
            );
            self.pending.push(Fetched { head, bufs });
        }
    }

    /// Does the pending request `i` and puts it in the used ring, finished as `how`.
    fn finish(&mut self, mem: &Mem, i: usize, how: Finish) {
        let f = self.pending.remove(i);
        let (header, rest) = f.bufs.split_first().expect("a header");
        let (status, data) = rest.split_last().expect("a status");
        assert_eq!((header.len, header.write), (16, false), "header {header:?}");
        assert_eq!((status.len, status.write), (1, true), "status {status:?}");
        let kind: u32 = mem.read(header.addr);
        let sector: u64 = mem.read(header.addr + 8);
        let mut at = (sector * SECTOR) as usize;
        let mut written = 1u32;
        match kind {
            T_IN => {
                for b in data {
                    assert!(b.write, "read data is device-writable");
                    mem.copy_in(b.addr, &self.disk[at..at + b.len as usize]);
                    at += b.len as usize;
                    written += b.len;
                }
            }
            T_OUT => {
                for b in data {
                    assert!(!b.write, "write data is device-readable");
                    let bytes = mem.copy_out(b.addr, b.len as usize);
                    self.disk[at..at + b.len as usize].copy_from_slice(&bytes);
                    at += b.len as usize;
                }
            }
            T_GET_ID => {
                let [b] = data else {
                    panic!("one ID descriptor")
                };
                assert!(b.write);
                assert_eq!(b.len, 20);
                mem.copy_in(b.addr, b"0123456789ABCDEF\0\0\0\0");
                written += b.len;
            }
            T_FLUSH => {
                assert!(data.is_empty());
                self.flushes += 1;
            }
            _ => panic!("request type {kind}"),
        }
        let code = match how {
            Finish::IoErr => 1,
            Finish::Unsupp => 2,
            _ => 0,
        };
        if how != Finish::NoStatus {
            mem.write(status.addr, code as u8);
        }
        let len = match how {
            Finish::Short => written - 1,
            Finish::Long => written + 4096,
            _ => written,
        };
        self.push_used(mem, u32::from(f.head), len);
    }

    /// Puts `(id, len)` in the used ring and publishes it.
    fn push_used(&mut self, mem: &Mem, id: u32, len: u32) {
        let slot = u64::from(self.used_idx) % u64::from(self.size);
        mem.write(self.used + 4 + 8 * slot, id);
        mem.write(self.used + 8 + 8 * slot, len);
        self.used_idx = self.used_idx.wrapping_add(1);
        mem.write(self.used + 2, self.used_idx);
    }

    /// Finishes every pending request, oldest first (or newest first if `reverse`).
    fn finish_all(&mut self, mem: &Mem, reverse: bool) {
        while !self.pending.is_empty() {
            let i = if reverse { self.pending.len() - 1 } else { 0 };
            self.finish(mem, i, Finish::Ok);
        }
    }
}

/// A driver, its device and memory, and the connections' keys.
struct Rig {
    mem: Mem,
    blk: Blk<'static, u32>,
    dev: Device,
    next_conn: u64,
    next_txid: u32,
    next_obj: u32,
    replies: Vec<Reply>,
    release: Vec<Release<u32>>,
    /// Every attached object's pages, by handle.
    objects: BTreeMap<u32, Vec<u64>>,
    next_phys: u64,
    node: u64,
}

impl Rig {
    fn new(queue_size: u16, sectors: u64, features: u64) -> Rig {
        let mut mem = Mem::default();
        let queue = SplitQueue::new(queue_size, mem.page(QUEUE_PHYS), QUEUE_PHYS);
        let headers = mem.page(HEADERS_PHYS);
        let disk = Disk::new(sectors, features);
        let blk = Blk::new(disk, queue, headers, HEADERS_PHYS);
        let dev = Device::new(blk.queue_size(), blk.queue_phys(), sectors);
        let mut rig = Rig {
            mem,
            blk,
            dev,
            next_conn: 100,
            next_txid: 1,
            next_obj: 1,
            replies: Vec::new(),
            release: Vec::new(),
            objects: BTreeMap::new(),
            next_phys: OBJECTS_PHYS,
            node: 0,
        };
        rig.node = rig.open(None, NODE, dir::NODE).expect("the node");
        rig
    }

    fn disk() -> Rig {
        Rig::new(QUEUE_SIZE, 8192, F_VERSION_1 | F_FLUSH)
    }

    /// An open as `Server` would pass it: the new connection's key, or the refusal.
    fn open(&mut self, from: Option<u64>, path: &str, flags: u32) -> Result<u64, Status> {
        let conn = self.next_conn;
        self.next_conn += 1;
        self.blk.open(from, conn, path, flags).map(|k| {
            assert_eq!(k, kind::SERVICE);
            conn
        })
    }

    /// A client opened for writing.
    fn client(&mut self) -> u64 {
        let node = self.node;
        self.open(Some(node), "", dir::WRITE).expect("a client")
    }

    /// A client opened without `WRITE`.
    fn reader(&mut self) -> u64 {
        let node = self.node;
        self.open(Some(node), "", 0).expect("a reader")
    }

    fn txid(&mut self) -> u32 {
        self.next_txid += 1;
        self.next_txid
    }

    /// Sends `msg` (its txid set) with `handles`: the immediate reply's header, if any.
    fn send(&mut self, conn: u64, mut msg: Vec<u8>, handles: Vec<u32>) -> Option<Header> {
        let txid = self.txid();
        set_txid(&mut msg, txid).expect("a header");
        let objects = &self.objects;
        let reply = self.blk.request(
            conn,
            &msg,
            handles,
            |h| objects.get(h).cloned().ok_or(INVALID),
            &mut self.release,
        )?;
        let header = Header::decode(&reply).expect("a reply header");
        assert_eq!(header.txid, txid);
        Some(header)
    }

    /// An object of `pages` pages at scattered physical addresses: its handle.
    fn object(&mut self, pages: usize) -> u32 {
        let h = self.next_obj;
        self.next_obj += 1;
        let mut addrs = Vec::new();
        for _ in 0..pages {
            // Every other page, backwards within each pair of pairs: never contiguous.
            let phys = self.next_phys;
            self.next_phys += 2 * PAGE as u64;
            self.mem.page(phys);
            addrs.push(phys);
        }
        addrs.reverse();
        self.objects.insert(h, addrs);
        h
    }

    /// Attaches a new object of `pages` pages: (handle, id).
    fn attach(&mut self, conn: u64, pages: usize) -> (u32, u32) {
        let h = self.object(pages);
        let msg = encode_msg(|b| AttachVmo.encode(b));
        let txid = self.txid();
        let mut msg = msg;
        set_txid(&mut msg, txid).unwrap();
        let objects = &self.objects;
        let reply = self
            .blk
            .request(
                conn,
                &msg,
                vec![h],
                |h| objects.get(h).cloned().ok_or(INVALID),
                &mut self.release,
            )
            .expect("a reply");
        let attached = Attached::decode(&reply).expect("Attached");
        (h, attached.id)
    }

    fn io(&mut self, conn: u64, ordinal: u32, io: Io) -> (u32, Option<Header>) {
        let msg = encode_msg(|b| io.encode(ordinal, b));
        let txid = self.next_txid + 1;
        (txid, self.send(conn, msg, vec![]))
    }

    fn pump(&mut self) -> bool {
        self.blk.pump(&mut self.replies, &mut self.release)
    }

    /// Pumps, lets the device fetch, finishes all (in order or reversed), completes; repeats
    /// until nothing is left.
    fn run(&mut self, reverse: bool) {
        for _ in 0..1000 {
            self.pump();
            self.dev.fetch(&self.mem);
            if self.dev.pending.is_empty() {
                return;
            }
            self.dev.finish_all(&self.mem, reverse);
            self.blk.complete(&mut self.replies, &mut self.release);
        }
        panic!("requests never drain");
    }

    /// The replies so far, as (conn, txid, status), taken.
    fn take_replies(&mut self) -> Vec<(u64, u32, Status)> {
        core::mem::take(&mut self.replies)
            .into_iter()
            .map(|r| {
                let h = Header::decode(&r.bytes).expect("a header");
                (r.conn, h.txid, h.status)
            })
            .collect()
    }

    /// Byte `at` of object `h`.
    fn object_bytes(&self, h: u32, at: u64, len: usize) -> Vec<u8> {
        let pages = &self.objects[&h];
        (0..len as u64)
            .map(|i| {
                let b = at + i;
                self.mem
                    .read::<u8>(pages[(b / PAGE as u64) as usize] + b % PAGE as u64)
            })
            .collect()
    }

    fn fill_object(&self, h: u32, at: u64, bytes: &[u8]) {
        let pages = &self.objects[&h];
        for (i, v) in bytes.iter().enumerate() {
            let b = at + i as u64;
            self.mem
                .write(pages[(b / PAGE as u64) as usize] + b % PAGE as u64, *v);
        }
    }
}

fn encode_msg(f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut buf = vec![0u8; 256];
    let n = f(&mut buf).expect("encodes");
    buf.truncate(n);
    buf
}

fn sector_bytes(n: u64) -> Vec<u8> {
    let mut s = vec![0u8; SECTOR as usize];
    s[..4].copy_from_slice(b"SUMI");
    s[4..8].copy_from_slice(&(n as u32).to_le_bytes());
    s
}

fn io(id: u32, offset: u64, sector: u64, count: u32) -> Io {
    Io {
        id,
        offset,
        sector,
        count,
    }
}

#[test]
fn features() {
    assert_eq!(negotiate(0), None);
    assert_eq!(negotiate(F_FLUSH | F_RO), None);
    assert_eq!(negotiate(F_VERSION_1), Some(F_VERSION_1));
    // QEMU offers much more; only these three are taken.
    let offered = F_VERSION_1 | F_FLUSH | F_RO | 1 << 1 | 1 << 2 | 1 << 6 | 1 << 28 | 1 << 33;
    assert_eq!(negotiate(offered), Some(F_VERSION_1 | F_FLUSH | F_RO));
    let disk = Disk::new(8192, F_VERSION_1 | F_RO);
    assert_eq!(
        disk,
        Disk {
            sectors: 8192,
            read_only: true,
            flush: false
        }
    );
}

#[test]
fn opens() {
    let mut rig = Rig::disk();
    let node = rig.node;
    // On outgoing: only the node's name.
    assert_eq!(rig.open(None, "kbd", dir::NODE), Err(NOT_FOUND));
    assert_eq!(rig.open(None, "", 0), Err(NOT_FOUND));
    // On the node connection: the empty path makes a client; anything else is NOT_FOUND.
    assert_eq!(rig.open(Some(node), "x", 0), Err(NOT_FOUND));
    let denied = from_error(Error::AccessDenied);
    assert_eq!(rig.open(Some(node), "", dir::NODE), Err(denied));
    let clients: Vec<u64> = (0..BLK_MAX_CLIENTS).map(|_| rig.reader()).collect();
    assert_eq!(rig.blk.clients(), BLK_MAX_CLIENTS);
    // A ninth is BUSY, until one closes.
    assert_eq!(rig.open(Some(node), "", 0), Err(BUSY));
    // On a client: nothing opens. On an unknown connection: UNAVAILABLE.
    assert_eq!(rig.open(Some(clients[0]), "", 0), Err(UNSUPPORTED));
    assert_eq!(rig.open(Some(9999), "", 0), Err(UNAVAILABLE));
    rig.blk.closed(clients[3], &mut rig.release);
    assert!(rig.release.is_empty());
    assert_eq!(rig.blk.clients(), BLK_MAX_CLIENTS - 1);
    rig.reader();
    // A client straight on outgoing (nobody but the device manager writes there).
    rig.blk.closed(clients[4], &mut rig.release);
    assert!(rig.open(None, NODE, 0).is_ok());
    // A node connection closing frees nothing.
    rig.blk.closed(node, &mut rig.release);
    assert_eq!(rig.blk.clients(), BLK_MAX_CLIENTS);
}

#[test]
fn get_info_and_requests_on_the_wrong_connection() {
    let mut rig = Rig::new(QUEUE_SIZE, 8192, F_VERSION_1 | F_RO);
    let c = rig.client();
    let msg = encode_msg(|b| GetInfo.encode(b));
    let txid = rig.txid();
    let mut m = msg.clone();
    set_txid(&mut m, txid).unwrap();
    let reply = rig
        .blk
        .request(c, &m, vec![], |_| Err(INVALID), &mut rig.release)
        .expect("a reply");
    assert_eq!(
        Info::decode(&reply),
        Ok(Info {
            sectors: 8192,
            sector_size: 512,
            read_only: true,
            generation: 0,
        })
    );
    assert_eq!(Header::decode(&reply).unwrap().txid, txid);
    // On the node connection: UNSUPPORTED, and its handles are closed.
    let node = rig.node;
    let h = rig.send(node, msg.clone(), vec![7]).expect("a reply");
    assert_eq!(h.status, UNSUPPORTED);
    assert_eq!(rig.release, [Release::Close(7)]);
    rig.release.clear();
    // An unknown ordinal; a truncated header (no reply); handles on GetInfo.
    let mut other = msg.clone();
    other[4..8].copy_from_slice(&0x399u32.to_le_bytes());
    assert_eq!(rig.send(c, other, vec![]).unwrap().status, UNSUPPORTED);
    assert_eq!(
        rig.blk
            .request(c, &msg[..10], vec![3], |_| Err(INVALID), &mut rig.release),
        None
    );
    assert_eq!(rig.release, [Release::Close(3)]);
    rig.release.clear();
    assert_eq!(
        rig.send(c, msg.clone(), vec![4]).unwrap().status,
        BAD_MESSAGE
    );
    assert_eq!(rig.release, [Release::Close(4)]);
    // A GetInfo with a body is not a GetInfo.
    let mut long = msg;
    long.push(0);
    assert_eq!(rig.send(c, long, vec![]).unwrap().status, BAD_MESSAGE);
}

#[test]
fn attach_and_detach() {
    let mut rig = Rig::disk();
    let c = rig.reader();
    let attach = encode_msg(|b| AttachVmo.encode(b));
    // Exactly one handle.
    assert_eq!(
        rig.send(c, attach.clone(), vec![]).unwrap().status,
        BAD_MESSAGE
    );
    assert_eq!(
        rig.send(c, attach.clone(), vec![1, 2]).unwrap().status,
        BAD_MESSAGE
    );
    assert_eq!(rig.release, [Release::Close(1), Release::Close(2)]);
    rig.release.clear();
    // A pin that fails passes its status on; the handle is closed, not unpinned.
    assert_eq!(
        rig.send(c, attach.clone(), vec![77]).unwrap().status,
        INVALID
    );
    assert_eq!(rig.release, [Release::Close(77)]);
    rig.release.clear();
    let ids: Vec<(u32, u32)> = (0..MAX_ATTACHED).map(|_| rig.attach(c, 1)).collect();
    let mut sorted: Vec<u32> = ids.iter().map(|&(_, id)| id).collect();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), MAX_ATTACHED, "distinct ids {ids:?}");
    assert!(sorted.iter().all(|&id| id != 0));
    // A ninth is NoMemory.
    let h = rig.object(1);
    let status = rig.send(c, attach.clone(), vec![h]).unwrap().status;
    assert_eq!(status, from_error(Error::NoMemory));
    assert_eq!(rig.release, [Release::Close(h)]);
    rig.release.clear();
    // Detach: unpinned at once (nothing in flight); then its id is unknown.
    let detach = |id| encode_msg(|b| DetachVmo { id }.encode(b));
    let (h0, id0) = ids[0];
    assert_eq!(rig.send(c, detach(id0), vec![]).unwrap().status, OK);
    assert_eq!(rig.release, [Release::Unpin(h0)]);
    rig.release.clear();
    assert_eq!(rig.send(c, detach(id0), vec![]).unwrap().status, INVALID);
    assert_eq!(rig.send(c, detach(9999), vec![]).unwrap().status, INVALID);
    // Ids are per client.
    let other = rig.reader();
    assert_eq!(
        rig.send(other, detach(ids[1].1), vec![]).unwrap().status,
        INVALID
    );
    // Room again.
    rig.attach(c, 1);
    // Closing the client unpins all of them.
    rig.blk.closed(c, &mut rig.release);
    assert_eq!(rig.release.len(), MAX_ATTACHED);
    assert!(rig.release.iter().all(|r| matches!(r, Release::Unpin(_))));
    assert_eq!(rig.blk.clients(), 1);
}

#[test]
fn request_checks() {
    let mut rig = Rig::new(QUEUE_SIZE, 8192, F_VERSION_1 | F_RO);
    let c = rig.client();
    let (_, id) = rig.attach(c, 4);
    let bad = [
        // Not a multiple of 512 (the selftest's case).
        io(id, 100, 0, 1),
        // Past the object (16 KiB).
        io(id, 16 * 1024 - 512, 0, 2),
        io(id, u64::MAX - 511, 0, 1),
        // No sectors, too many.
        io(id, 0, 0, 0),
        io(id, 0, 0, MAX_SECTORS_PER_IO + 1),
        // Past the disk.
        io(id, 0, 8191, 2),
        io(id, 0, u64::MAX, 1),
        // Not attached.
        io(id + 1, 0, 0, 1),
    ];
    for b in bad {
        assert_eq!(
            rig.io(c, READ, b).1.map(|h| h.status),
            Some(INVALID),
            "{b:?}"
        );
    }
    // The last sector, the whole object: fine.
    assert_eq!(rig.io(c, READ, io(id, 0, 8191, 1)).1, None);
    assert_eq!(rig.io(c, READ, io(id, 0, 0, 32)).1, None);
    // A read-only disk refuses writes.
    let w = rig.io(c, WRITE, io(id, 0, 0, 1)).1.map(|h| h.status);
    assert_eq!(w, Some(from_error(Error::AccessDenied)));
    // A flush on a disk without a write cache is done at once.
    let flush = encode_msg(|b| Flush.encode(b));
    assert_eq!(rig.send(c, flush, vec![]).unwrap().status, OK);
    // A malformed Io.
    let mut msg = encode_msg(|b| io(id, 0, 0, 1).encode(READ, b));
    msg.pop();
    assert_eq!(rig.send(c, msg, vec![]).unwrap().status, BAD_MESSAGE);
    rig.run(false);
    assert_eq!(rig.take_replies().len(), 2);
}

#[test]
fn read_lands_in_the_object() {
    let mut rig = Rig::disk();
    let c = rig.client();
    let (h, id) = rig.attach(c, 2);
    // Sector 7 into the start of the object, and sectors 8–9 across its page boundary.
    let (t1, now) = rig.io(c, READ, io(id, 0, 7, 1));
    assert_eq!(now, None);
    let (t2, now) = rig.io(c, READ, io(id, 3584, 8, 2));
    assert_eq!(now, None);
    assert_eq!(rig.blk.pending(), (2, 0));
    assert!(rig.pump());
    assert_eq!(rig.blk.pending(), (0, 2));
    rig.dev.fetch(&rig.mem);
    // Header, data (one descriptor per page of the range), status.
    let lens: Vec<Vec<u32>> = rig
        .dev
        .pending
        .iter()
        .map(|f| f.bufs.iter().map(|b| b.len).collect())
        .collect();
    assert_eq!(lens, [vec![16, 512, 1], vec![16, 512, 512, 1]]);
    let pages = rig.objects[&h].clone();
    let second = &rig.dev.pending[1].bufs;
    assert_eq!(second[1].addr, pages[0] + 3584);
    assert_eq!(second[2].addr, pages[1]);
    rig.dev.finish_all(&rig.mem, true);
    assert!(!rig.pump());
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    // Completion order: the second first.
    assert_eq!(rig.take_replies(), [(c, t2, OK), (c, t1, OK)]);
    assert_eq!(rig.object_bytes(h, 0, 512), sector_bytes(7));
    assert_eq!(rig.object_bytes(h, 3584, 512), sector_bytes(8));
    assert_eq!(rig.object_bytes(h, 4096, 512), sector_bytes(9));
    assert_eq!(rig.blk.pending(), (0, 0));
}

#[test]
fn write_then_flush_then_read_back() {
    let mut rig = Rig::disk();
    let c = rig.client();
    let (h, id) = rig.attach(c, 1);
    let pattern: Vec<u8> = (0..512u32).map(|i| (i * 7 + 3) as u8).collect();
    rig.fill_object(h, 1024, &pattern);
    let (tw, _) = rig.io(c, WRITE, io(id, 1024, 100, 1));
    rig.run(false);
    assert_eq!(rig.take_replies(), [(c, tw, OK)]);
    assert_eq!(&rig.dev.disk[100 * 512..101 * 512], &pattern[..]);
    let flush = encode_msg(|b| Flush.encode(b));
    assert_eq!(rig.send(c, flush, vec![]), None);
    rig.run(false);
    assert_eq!(rig.dev.flushes, 1);
    assert_eq!(rig.take_replies().len(), 1);
    let (tr, _) = rig.io(c, READ, io(id, 0, 100, 1));
    rig.run(false);
    assert_eq!(rig.take_replies(), [(c, tr, OK)]);
    assert_eq!(rig.object_bytes(h, 0, 512), pattern);
}

#[test]
fn writes_need_a_write_open() {
    let mut rig = Rig::disk();
    let denied = Some(from_error(Error::AccessDenied));
    let r = rig.reader();
    let (_, id) = rig.attach(r, 1);
    assert_eq!(
        rig.io(r, WRITE, io(id, 0, 100, 1)).1.map(|h| h.status),
        denied
    );
    assert_eq!(rig.io(r, READ, io(id, 0, 100, 1)).1, None);
    let info = encode_msg(|b| GetInfo.encode(b));
    assert_eq!(rig.send(r, info, vec![]).unwrap().status, OK);
    let flush = encode_msg(|b| Flush.encode(b));
    assert_eq!(rig.send(r, flush, vec![]), None);
    rig.run(false);
    // The read and the flush; the refused write never reached the device.
    assert_eq!(rig.take_replies().len(), 2);
    assert_eq!(rig.dev.flushes, 1);
    // A writer is alone on the disk (6J-5): the reader goes first.
    rig.blk.closed(r, &mut rig.release);
    let w = rig.client();
    let (_, id) = rig.attach(w, 1);
    let (t, refused) = rig.io(w, WRITE, io(id, 0, 100, 1));
    assert_eq!(refused, None);
    rig.run(false);
    assert_eq!(rig.take_replies(), [(w, t, OK)]);
}

/// Eight readers share the disk, and none of them may write.
#[test]
fn eight_readers_share_the_disk() {
    let mut rig = Rig::disk();
    let denied = Some(from_error(Error::AccessDenied));
    let mut clients = Vec::new();
    for _ in 0..BLK_MAX_CLIENTS {
        let c = rig.reader();
        let (_, id) = rig.attach(c, 1);
        clients.push((c, id));
    }
    assert!(!rig.blk.writer());
    for &(c, id) in &clients {
        let got = rig.io(c, WRITE, io(id, 0, 100, 1)).1.map(|h| h.status);
        assert_eq!(got, denied);
        assert_eq!(rig.io(c, READ, io(id, 0, 100, 1)).1, None);
    }
    rig.run(false);
    assert_eq!(rig.take_replies().len(), BLK_MAX_CLIENTS);
}

/// A reader can open beside another reader with a request still in
/// the device. Only the explicit probe proves a rescan may proceed.
#[test]
fn rescan_waits_for_a_closing_reader_without_opening_for_write() {
    let mut rig = Rig::disk();
    let old = rig.reader();
    let (_, id) = rig.attach(old, 1);
    let probe = encode_msg(|b| block::CheckIdle.encode(b));
    assert_eq!(rig.send(old, probe.clone(), vec![]).unwrap().status, BUSY);
    assert_eq!(rig.io(old, READ, io(id, 0, 7, 1)).1, None);
    rig.pump();
    rig.blk.closed(old, &mut rig.release);
    let now = rig.reader();
    assert_eq!(rig.send(now, probe.clone(), vec![]).unwrap().status, BUSY);
    assert!(!rig.blk.writer());
    rig.run(false);
    assert_eq!(rig.send(now, probe.clone(), vec![]).unwrap().status, OK);
    assert_eq!(
        rig.send(now, probe.clone(), vec![7]).unwrap().status,
        BAD_MESSAGE
    );
    let mut malformed = probe.clone();
    malformed.push(0);
    assert_eq!(
        rig.send(now, malformed, vec![]).unwrap().status,
        BAD_MESSAGE
    );
    let next = rig.reader();
    assert_eq!(rig.send(now, probe.clone(), vec![]).unwrap().status, BUSY);
    rig.blk.closed(next, &mut rig.release);
    rig.blk.closed(now, &mut rig.release);
    let writer = rig.client();
    assert_eq!(rig.send(writer, probe, vec![]).unwrap().status, BUSY);
}

/// 6J-5: one writer alone or a set of readers, never both. A writer waits for every client,
/// closing ones with requests in flight included; while a writer is there, open or closing
/// with requests in flight, every open is `BUSY`; a reader admitted after it proves it
/// drained.
#[test]
fn a_writer_is_exclusive() {
    let mut rig = Rig::disk();
    let node = rig.node;
    let r = rig.reader();
    let (_, rid) = rig.attach(r, 1);
    assert_eq!(rig.open(Some(node), "", dir::WRITE), Err(BUSY));
    // A reader closed with a read in the device still holds the disk against a writer.
    let (t, now) = rig.io(r, READ, io(rid, 0, 7, 1));
    assert_eq!(now, None);
    rig.pump();
    rig.blk.closed(r, &mut rig.release);
    assert_eq!(rig.blk.clients(), 1);
    assert_eq!(rig.open(Some(node), "", dir::WRITE), Err(BUSY));
    rig.run(false);
    // Nobody waits for the closed reader's reply.
    assert!(
        rig.take_replies()
            .iter()
            .all(|&(c, tx, _)| (c, tx) != (r, t))
    );
    assert_eq!(rig.blk.clients(), 0);
    // Now the writer is admitted, and alone: no reader and no second writer.
    let w = rig.client();
    assert!(rig.blk.writer());
    assert_eq!(rig.open(Some(node), "", 0), Err(BUSY));
    assert_eq!(rig.open(Some(node), "", dir::WRITE), Err(BUSY));
    // A writer closed with a write in the device still holds the disk: not drained.
    let (_, wid) = rig.attach(w, 1);
    let (_, now) = rig.io(w, WRITE, io(wid, 0, 100, 1));
    assert_eq!(now, None);
    rig.pump();
    rig.blk.closed(w, &mut rig.release);
    assert!(rig.blk.writer());
    assert_eq!(rig.open(Some(node), "", 0), Err(BUSY));
    // Once the device completes it, the disk is free: a reader proves the drain.
    rig.run(false);
    assert!(!rig.blk.writer());
    assert_eq!(rig.blk.clients(), 0);
    let probe = rig.reader();
    let rescue = rig.reader();
    assert_eq!(rig.open(Some(node), "", dir::WRITE), Err(BUSY));
    rig.blk.closed(probe, &mut rig.release);
    rig.blk.closed(rescue, &mut rig.release);
    // A writer closed with nothing in flight frees the disk at once.
    let w = rig.client();
    rig.blk.closed(w, &mut rig.release);
    assert!(!rig.blk.writer());
    rig.reader();
}

#[test]
fn sixteen_64k_reads_wait_in_the_fifo() {
    let mut rig = Rig::disk();
    let c = rig.client();
    // 16 × 64 KiB, starting half a page in: each read spans 17 pages (19 descriptors), so
    // the 64-entry queue holds 3 at a time.
    let (h, id) = rig.attach(c, 16 * 16 + 1);
    let mut txids = Vec::new();
    for i in 0..16u64 {
        let (t, now) = rig.io(c, READ, io(id, 2048 + i * 65536, i * 128, 128));
        assert_eq!(now, None);
        txids.push(t);
    }
    // A seventeenth is ShouldWait.
    let (_, now) = rig.io(c, READ, io(id, 0, 0, 1));
    assert_eq!(now.map(|h| h.status), Some(from_error(Error::ShouldWait)));
    assert!(rig.pump());
    assert_eq!(rig.blk.pending(), (13, 3));
    // The device sees them in arrival order.
    rig.dev.fetch(&rig.mem);
    let sectors: Vec<u64> = rig
        .dev
        .pending
        .iter()
        .map(|f| rig.mem.read::<u64>(f.bufs[0].addr + 8))
        .collect();
    assert_eq!(sectors, [0, 128, 256]);
    assert!(rig.dev.pending.iter().all(|f| f.bufs.len() == 19));
    rig.run(true);
    let replies = rig.take_replies();
    assert_eq!(replies.len(), 16);
    assert!(replies.iter().all(|&(conn, _, s)| conn == c && s == OK));
    let mut got: Vec<u32> = replies.iter().map(|r| r.1).collect();
    got.sort();
    assert_eq!(got, txids);
    for i in 0..16u64 {
        for s in [0, 77, 127] {
            let at = 2048 + i * 65536 + s * 512;
            assert_eq!(rig.object_bytes(h, at, 512), sector_bytes(i * 128 + s));
        }
    }
    // Room for 16 again.
    let (_, now) = rig.io(c, READ, io(id, 0, 0, 1));
    assert_eq!(now, None);
}

#[test]
fn device_errors() {
    for (how, want) in [
        (Finish::Ok, OK),
        (Finish::IoErr, IO),
        (Finish::Unsupp, UNSUPPORTED),
        (Finish::NoStatus, IO),
        (Finish::Short, IO),
        // Clamped to what the chain holds.
        (Finish::Long, OK),
    ] {
        let mut rig = Rig::disk();
        let c = rig.client();
        let (_, id) = rig.attach(c, 1);
        let (t, _) = rig.io(c, READ, io(id, 0, 3, 2));
        rig.pump();
        rig.dev.fetch(&rig.mem);
        rig.dev.finish(&rig.mem, 0, how);
        rig.blk.complete(&mut rig.replies, &mut rig.release);
        assert_eq!(rig.take_replies(), [(c, t, want)], "{how:?}");
    }
}

#[test]
fn bogus_used_entries_are_ignored() {
    let mut rig = Rig::disk();
    let c = rig.client();
    let (_, id) = rig.attach(c, 1);
    let (t, _) = rig.io(c, READ, io(id, 0, 3, 1));
    rig.pump();
    rig.dev.fetch(&rig.mem);
    // Entries naming heads not in flight, then the real one.
    rig.dev.push_used(&rig.mem, 63, 513);
    rig.dev.push_used(&rig.mem, 1000, 513);
    rig.dev.finish(&rig.mem, 0, Finish::Ok);
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    assert_eq!(rig.take_replies(), [(c, t, OK)]);
    // The same head again: already done.
    rig.dev.push_used(&rig.mem, 0, 513);
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    assert!(rig.take_replies().is_empty());
}

#[test]
fn close_unpins_after_requests_in_flight_complete() {
    let mut rig = Rig::disk();
    let c = rig.client();
    let (h1, id1) = rig.attach(c, 17 * 6);
    let (h2, _) = rig.attach(c, 1);
    for i in 0..6u64 {
        rig.io(c, READ, io(id1, i * 17 * 4096, 0, 128));
    }
    rig.pump();
    assert_eq!(rig.blk.pending(), (3, 3));
    rig.dev.fetch(&rig.mem);
    rig.blk.closed(c, &mut rig.release);
    // The idle object goes at once; the busy one waits; the FIFO's requests are dropped.
    assert_eq!(rig.release, [Release::Unpin(h2)]);
    rig.release.clear();
    assert_eq!(rig.blk.pending(), (0, 3));
    assert_eq!(rig.blk.clients(), 1, "still counted while its requests run");
    rig.dev.finish(&rig.mem, 0, Finish::Ok);
    rig.dev.finish(&rig.mem, 0, Finish::Ok);
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    assert!(rig.release.is_empty());
    rig.dev.finish(&rig.mem, 0, Finish::IoErr);
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    assert_eq!(rig.release, [Release::Unpin(h1)]);
    // Nobody to answer.
    assert!(rig.replies.is_empty());
    assert_eq!(rig.blk.clients(), 0);
    assert!(!rig.pump());
}

#[test]
fn detach_waits_for_its_requests() {
    let mut rig = Rig::disk();
    let c = rig.client();
    let (h1, id1) = rig.attach(c, 1);
    let (_, id2) = rig.attach(c, 1);
    let (t1, _) = rig.io(c, READ, io(id1, 0, 1, 1));
    let (t2, _) = rig.io(c, READ, io(id2, 0, 2, 1));
    rig.pump();
    rig.dev.fetch(&rig.mem);
    let detach = encode_msg(|b| DetachVmo { id: id1 }.encode(b));
    assert_eq!(rig.send(c, detach, vec![]).unwrap().status, OK);
    assert!(rig.release.is_empty(), "the device may still write it");
    // No new request may use it.
    let (_, now) = rig.io(c, READ, io(id1, 0, 1, 1));
    assert_eq!(now.map(|h| h.status), Some(INVALID));
    rig.dev.finish(&rig.mem, 1, Finish::Ok);
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    assert!(rig.release.is_empty());
    rig.dev.finish(&rig.mem, 0, Finish::Ok);
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    assert_eq!(rig.release, [Release::Unpin(h1)]);
    assert_eq!(rig.take_replies(), [(c, t2, OK), (c, t1, OK)]);
}

#[test]
fn a_tiny_queue_refuses_what_never_fits() {
    // A device offering 8 entries: a request spanning 7 pages (9 descriptors) can never go.
    let mut rig = Rig::new(8, 8192, F_VERSION_1 | F_FLUSH);
    let c = rig.client();
    let (_, id) = rig.attach(c, 8);
    let (_, now) = rig.io(c, READ, io(id, 0, 0, 7 * 8));
    assert_eq!(now.map(|h| h.status), Some(IO));
    // Six pages (8 descriptors) fit, one at a time.
    let (t1, _) = rig.io(c, READ, io(id, 0, 0, 6 * 8));
    let (t2, _) = rig.io(c, READ, io(id, 0, 0, 6 * 8));
    rig.pump();
    assert_eq!(rig.blk.pending(), (1, 1));
    rig.run(false);
    assert_eq!(rig.take_replies(), [(c, t1, OK), (c, t2, OK)]);
    // A one-entry queue cannot even hold a flush.
    let mut rig = Rig::new(1, 8192, F_VERSION_1 | F_FLUSH);
    let c = rig.client();
    let flush = encode_msg(|b| Flush.encode(b));
    assert_eq!(rig.send(c, flush, vec![]).unwrap().status, IO);
}

/// A small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 10 000 random steps: random (often malformed) messages, opens, closes, attaches, detaches
/// and requests, with the device finishing in random order and in random ways. Nothing
/// panics; every request is answered once while its client is connected; at the end every
/// attached object is released exactly once and nothing is left.
#[test]
fn random_traffic_never_panics_and_releases_everything() {
    let mut rng = Rng(0x5EED_B10C);
    let mut rig = Rig::new(16, 256, F_VERSION_1 | F_FLUSH);
    let mut clients: Vec<u64> = Vec::new();
    let mut attached: Vec<u32> = Vec::new();
    // Every handle sent; each must come back exactly once (closed, or unpinned).
    let mut given: Vec<u32> = Vec::new();
    // Requests the device answered: [failed, OK].
    let mut done = [0usize; 2];
    // The ids each client was given.
    let mut ids: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
    let mut waiting: BTreeMap<u32, u64> = BTreeMap::new();
    let ordinals = [
        block::GET_INFO,
        block::ATTACH_VMO,
        block::DETACH_VMO,
        READ,
        WRITE,
        block::FLUSH,
        0x42,
    ];
    let hows = [
        Finish::Ok,
        Finish::Ok,
        Finish::Ok,
        Finish::IoErr,
        Finish::Unsupp,
        Finish::NoStatus,
        Finish::Short,
        Finish::Long,
    ];
    for step in 0..10_000 {
        match rng.below(12) {
            0 => {
                // Writers and readers (6J-5: a writer is admitted alone).
                let node = rig.node;
                let flags = if rng.below(3) == 0 { dir::WRITE } else { 0 };
                if let Ok(c) = rig.open(Some(node), "", flags) {
                    clients.push(c);
                }
            }
            1 if !clients.is_empty() => {
                if rng.below(4) != 0 {
                    continue;
                }
                let c = clients.swap_remove(rng.below(clients.len() as u64) as usize);
                rig.blk.closed(c, &mut rig.release);
                waiting.retain(|_, conn| *conn != c);
            }
            2 if !clients.is_empty() => {
                // Mostly one handle, sometimes none or two.
                let c = clients[rng.below(clients.len() as u64) as usize];
                let n = [1, 1, 1, 0, 2][rng.below(5) as usize];
                let handles: Vec<u32> = (0..n)
                    .map(|_| {
                        let pages = 1 + rng.below(40) as usize;
                        rig.object(pages)
                    })
                    .collect();
                given.extend(&handles);
                let mut msg = encode_msg(|b| AttachVmo.encode(b));
                let one = handles.first().copied();
                let txid = rig.txid();
                set_txid(&mut msg, txid).unwrap();
                let objects = &rig.objects;
                let reply = rig.blk.request(
                    c,
                    &msg,
                    handles,
                    |h| objects.get(h).cloned().ok_or(INVALID),
                    &mut rig.release,
                );
                if let Some(Ok(a)) = reply.map(|r| Attached::decode(&r)) {
                    attached.extend(one);
                    ids.entry(c).or_default().push(a.id);
                }
            }
            3 if !clients.is_empty() => {
                // A random message: random ordinal, random body (mostly the right length).
                let c = clients[rng.below(clients.len() as u64) as usize];
                let ordinal = ordinals[rng.below(ordinals.len() as u64) as usize];
                let len = HEADER_LEN + rng.below(40) as usize;
                let mut msg: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                msg[4..8].copy_from_slice(&ordinal.to_le_bytes());
                msg[12..16].copy_from_slice(&0u32.to_le_bytes());
                let txid = rig.txid();
                set_txid(&mut msg, txid).unwrap();
                let handles: Vec<u32> = (0..rng.below(2)).map(|_| rig.object(1)).collect();
                given.extend(&handles);
                let one = handles.first().copied();
                let objects = &rig.objects;
                let reply = rig.blk.request(
                    c,
                    &msg,
                    handles,
                    |h| objects.get(h).cloned().ok_or(INVALID),
                    &mut rig.release,
                );
                match reply.map(|r| Header::decode(&r)) {
                    None => {
                        waiting.insert(txid, c);
                    }
                    // A random body that happens to be a well-formed `AttachVmo`.
                    Some(Ok(h)) if h.ordinal == block::ATTACH_VMO && h.status == OK => {
                        attached.extend(one);
                    }
                    Some(_) => {}
                }
            }
            4..=7 if !clients.is_empty() => {
                // A plausible read or write, often valid.
                let c = clients[rng.below(clients.len() as u64) as usize];
                // Mostly an id it attached (maybe detached since), sometimes any.
                let known = ids.get(&c).map_or(&[][..], Vec::as_slice);
                let id = match known.len() {
                    0 => 1 + rng.below(6) as u32,
                    n if rng.below(8) != 0 => known[n - 1 - rng.below(n.min(4) as u64) as usize],
                    _ => 1 + rng.below(40) as u32,
                };
                // Mostly small and on the disk; sometimes past the object, the disk or the
                // per-request cap.
                let count = if rng.below(8) == 0 {
                    1 + rng.below(130) as u32
                } else {
                    1 + rng.below(24) as u32
                };
                let io = io(id, rng.below(16) * 512, rng.below(260), count);
                let ordinal = if rng.below(3) == 0 { WRITE } else { READ };
                let (t, now) = rig.io(c, ordinal, io);
                if now.is_none() {
                    waiting.insert(t, c);
                }
            }
            8 if !clients.is_empty() => {
                let c = clients[rng.below(clients.len() as u64) as usize];
                let id = 1 + rng.below(6) as u32;
                let msg = encode_msg(|b| DetachVmo { id }.encode(b));
                rig.send(c, msg, vec![]);
            }
            9 => {
                rig.pump();
                rig.dev.fetch(&rig.mem);
            }
            _ => {
                if rng.below(40) == 0 {
                    // A medium change (KuraFS 6K-1): every client ends, its waiting requests
                    // with it; the device still finishes what it fetched,
                    // and none of their replies is given.
                    let before = rig.blk.generation();
                    let disk = rig.blk.disk();
                    let ended = rig.blk.medium_changed(disk, step, &mut rig.release);
                    assert!(rig.blk.generation() > before, "step {step}");
                    let mut open = clients.clone();
                    open.sort();
                    assert_eq!(ended, open, "step {step}");
                    waiting.retain(|_, conn| !ended.contains(conn));
                    clients.clear();
                }
                // The device finishes some, in random order and ways.
                for _ in 0..rng.below(4) {
                    if rig.dev.pending.is_empty() {
                        break;
                    }
                    let i = rng.below(rig.dev.pending.len() as u64) as usize;
                    let how = hows[rng.below(hows.len() as u64) as usize];
                    rig.dev.finish(&rig.mem, i, how);
                }
                if rng.below(20) == 0 {
                    // Junk in the used ring: heads that are never in flight.
                    let id = 16 + rng.below(1000) as u32;
                    rig.dev.push_used(&rig.mem, id, rng.next() as u32);
                }
                rig.blk.complete(&mut rig.replies, &mut rig.release);
            }
        }
        for r in rig.take_replies() {
            assert_eq!(waiting.remove(&r.1), Some(r.0), "step {step}: reply {r:?}");
            done[usize::from(r.2 == OK)] += 1;
        }
        // One writer alone, or readers (6J-5).
        assert!(!rig.blk.writer() || rig.blk.clients() == 1, "step {step}");
    }
    // Close everyone, let the device finish, and everything must be released.
    for c in clients.drain(..) {
        rig.blk.closed(c, &mut rig.release);
    }
    rig.run(false);
    rig.blk.complete(&mut rig.replies, &mut rig.release);
    assert!(rig.replies.is_empty());
    assert_eq!(rig.blk.pending(), (0, 0));
    assert_eq!(rig.blk.clients(), 0);
    let mut unpinned: Vec<u32> = rig
        .release
        .iter()
        .filter_map(|r| match r {
            Release::Unpin(h) => Some(*h),
            Release::Close(_) => None,
        })
        .collect();
    unpinned.sort();
    attached.sort();
    assert_eq!(unpinned, attached);
    let mut back: Vec<u32> = rig
        .release
        .iter()
        .map(|r| match r {
            Release::Unpin(h) | Release::Close(h) => *h,
        })
        .collect();
    back.sort();
    given.sort();
    assert_eq!(back, given, "every handle comes back exactly once");
    // The traffic reached the device both ways.
    assert!(done[0] > 100 && done[1] > 100, "{done:?}");
}

/// KuraFS 6K-1: only `end-on-change` alone turns the medium watch on; anything else is
/// refused, so a typo never starts a driver with the wrong rule.
#[test]
fn the_medium_watch_is_turned_on_by_its_argument_alone() {
    assert_eq!(end_on_change(&[]), Some(false));
    assert_eq!(end_on_change(&[b"end-on-change"]), Some(true));
    assert_eq!(end_on_change(&[b"end-on-change", b"end-on-change"]), None);
    assert_eq!(end_on_change(&[b"End-on-change"]), None);
    assert_eq!(end_on_change(&[b""]), None);
}

/// KuraFS 6K-1: generations only grow: the clock when it moved past the last, else one more.
#[test]
fn generations_only_grow() {
    assert_eq!(next_generation(5, 100), 100);
    assert_eq!(next_generation(100, 100), 101);
    assert_eq!(next_generation(100, 7), 101);
    assert_eq!(next_generation(u64::MAX, 7), u64::MAX);
    // A restarted driver starts from the clock, past every value the last one took, as long
    // as its changes came at most one per nanosecond.
    let mut g = 1_000;
    for now in [1_000, 1_000, 1_001, 5_000] {
        g = next_generation(g, now);
    }
    assert!(g < 5_001);
}

/// KuraFS 6K-1, invariant D17: a medium change ends every client as a close would (waiting
/// requests dropped, never sent; objects unpinned only once the device is done with them; a
/// writer holding the disk until then), keeps the node connection, and a new client sees the
/// new size and the new generation.
#[test]
fn a_medium_change_ends_every_client() {
    let mut rig = Rig::disk();
    rig.blk.set_generation(1_000);
    let node = rig.node;
    let w = rig.client();
    let (h1, id1) = rig.attach(w, 17 * 6);
    let (h2, _) = rig.attach(w, 1);
    for i in 0..6u64 {
        rig.io(w, WRITE, io(id1, i * 17 * 4096, 0, 128));
    }
    rig.pump();
    assert_eq!(rig.blk.pending(), (3, 3));
    rig.dev.fetch(&rig.mem);
    let info = encode_msg(|b| GetInfo.encode(b));
    let generation = |rig: &mut Rig, c: u64| {
        let mut m = info.clone();
        set_txid(&mut m, 9).unwrap();
        let r = rig
            .blk
            .request(c, &m, vec![], |_| Err(INVALID), &mut rig.release)
            .expect("a reply");
        Info::decode(&r).map(|i| (i.sectors, i.generation)).unwrap()
    };
    assert_eq!(generation(&mut rig, w), (8192, 1_000));
    let ended = rig.blk.medium_changed(
        Disk::new(4096, F_VERSION_1 | F_FLUSH),
        900,
        &mut rig.release,
    );
    assert_eq!(ended, [w]);
    // The idle object goes at once, the busy one waits; the waiting writes never go out.
    assert_eq!(rig.release, [Release::Unpin(h2)]);
    rig.release.clear();
    assert_eq!(rig.blk.pending(), (0, 3));
    assert!(!rig.pump(), "nothing waiting reaches the device");
    // The ended writer holds the disk while its writes are in the device.
    assert!(rig.blk.writer());
    assert_eq!(rig.open(Some(node), "", 0), Err(BUSY));
    // Its connection is gone: nothing more is served on it.
    let mut m = info.clone();
    set_txid(&mut m, 9).unwrap();
    let r = rig
        .blk
        .request(w, &m, vec![], |_| Err(INVALID), &mut rig.release)
        .expect("a reply");
    assert_ne!(Header::decode(&r).unwrap().status, OK);
    rig.run(false);
    assert_eq!(rig.release, [Release::Unpin(h1)]);
    assert!(
        rig.replies.is_empty(),
        "nobody waits for an ended client's replies"
    );
    assert_eq!(rig.blk.clients(), 0);
    // The node connection stays; a new client sees the medium as it is now.
    let r = rig.reader();
    assert_eq!(generation(&mut rig, r), (4096, 1_001));
    // A reader and a writer alike end; a change with no client ends nothing.
    let r2 = rig.reader();
    let mut ended = rig
        .blk
        .medium_changed(rig.blk.disk(), 5_000, &mut rig.release);
    ended.sort();
    assert_eq!(ended, [r, r2]);
    assert_eq!(rig.blk.generation(), 5_000);
    assert!(
        rig.blk
            .medium_changed(rig.blk.disk(), 5_000, &mut rig.release)
            .is_empty()
    );
    assert_eq!(rig.blk.generation(), 5_001);
    assert!(rig.open(Some(node), "", dir::WRITE).is_ok());
}

/// A blank target has no pool ID. The installer asks the device for
/// its serial on both the read-only and the exclusive connection.
#[test]
fn device_id_is_exact_bounded_and_holds_its_attachment_until_completion() {
    for (finish, status) in [
        (Finish::Ok, OK),
        (Finish::Short, IO),
        (Finish::Long, IO),
        (Finish::Unsupp, UNSUPPORTED),
    ] {
        let mut r = Rig::disk();
        let conn = r.reader();
        let (obj, id) = r.attach(conn, 1);
        let msg = encode_msg(|b| block::GetId { id }.encode(b));
        let addr = r.objects[&obj][0];
        r.mem.copy_in(addr, &[0x55; 32]);
        assert_eq!(r.send(conn, msg, vec![]), None);
        assert!(r.pump());
        r.dev.fetch(&r.mem);
        assert_eq!(r.dev.pending[0].bufs[1].len, 20);
        assert!(r.dev.pending[0].bufs[1].write);
        let detach = encode_msg(|b| DetachVmo { id }.encode(b));
        assert_eq!(r.send(conn, detach, vec![]).unwrap().status, OK);
        assert!(r.release.is_empty());
        r.dev.finish(&r.mem, 0, finish);
        r.blk.complete(&mut r.replies, &mut r.release);
        assert_eq!(Header::decode(&r.replies[0].bytes).unwrap().status, status);
        assert_eq!(r.mem.copy_out(addr + 20, 12), [0x55; 12]);
        assert_eq!(r.release, [Release::Unpin(obj)]);
        assert_eq!(r.dev.flushes, 0);
    }
}
