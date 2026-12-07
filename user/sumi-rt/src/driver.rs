//! The driver library (spec §13.2): what every driver `fudebako` starts needs.
//!
//! - [`take_device`] reads the `device` bootstrap channel's one [`DeviceInfo`] message and
//!   sorts the handles it carries ([`DeviceHandles`]).
//! - The resources: [`IoPorts`] (reads and writes by width), [`Mmio`] (a mapped region with
//!   volatile accessors), [`Irq`] (arm on a port, acknowledge) and [`Dma`] (pin a memory
//!   object, get its pages' addresses).
//! - [`raise_priority`]: a driver runs at its job's ceiling.
//! - [`InputServer`]: serves input nodes (`kbd`, `mouse`) in the input protocol (spec §13.3).
//!
//! **The interrupt loop** (spec §6.3) is: a packet for the interrupt → [`Irq::ack`] → service
//! the device until it has nothing pending → [`Irq::arm`] again. Acknowledging before
//! servicing means an interrupt that arrives meanwhile raises the signal again, and the
//! re-armed observation posts at once: nothing is lost.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::device::DeviceInfo;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::input::{Events, InputEvent, MAX_EVENTS};
use sumi_proto::{BUSY, NOT_FOUND, Status, UNAVAILABLE, UNSUPPORTED, dir, kind};

use crate::serve::{Handler, OpenRequest, Reply, Server};
use crate::{
    Bootstrap, Error, Handle, MAP_WRITE, MsgInfo, PRIORITY_MAX, PRIORITY_MIN, Packet, SIG_SIGNALED,
    channel_read, debug_format, dma_pin, dma_unpin, handle_close, ioport_read, ioport_write,
    irq_ack, thread_self, thread_set_priority, vm, wait_async,
};

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The handles a [`DeviceInfo`] carries, sorted (in the message's order within each kind).
#[derive(Debug)]
pub struct DeviceHandles {
    /// An MMIO memory object per memory BAR, in BAR order (map with [`Mmio::map`]).
    pub mmio: Vec<Handle>,
    pub irqs: Vec<Irq>,
    pub dma: Option<Dma>,
    pub io: Vec<IoPorts>,
}

/// The largest `DeviceInfo` message (it is about 100 bytes).
const DEVICE_INFO_MAX: usize = 512;

/// Takes the bootstrap handle `device` (from `boot`) and reads its one message: the device's
/// [`DeviceInfo`] and its handles, sorted. The channel is closed. `BadHandle` if there is no
/// `device`; `Invalid` if the message does not decode or carries another number of handles
/// than it says (the handles are then closed); a read's error otherwise (`ShouldWait`: no
/// message).
pub fn take_device(boot: &mut Bootstrap) -> Result<(DeviceInfo, DeviceHandles), Error> {
    let ch = boot.take("device").ok_or(Error::BadHandle)?;
    let mut buf = [0u8; DEVICE_INFO_MAX];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut info = MsgInfo::default();
    let read = channel_read(ch, &mut buf, &mut handles, &mut info);
    close(&[ch]);
    read?;
    let handles = &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)];
    let device = DeviceInfo::decode(&buf[..(info.bytes as usize).min(buf.len())]);
    let device = match device {
        Ok(d) if d.handles() == handles.len() => d,
        _ => {
            close(handles);
            return Err(Error::Invalid);
        }
    };
    // `handles()` counts them in this order: MMIO, interrupts, DMA, I/O ports.
    let (mmio, rest) = handles.split_at(usize::from(device.n_mmio));
    let (irqs, rest) = rest.split_at(usize::from(device.n_irq));
    let (dma, io) = rest.split_at(usize::from(device.has_dma));
    Ok((
        device,
        DeviceHandles {
            mmio: mmio.to_vec(),
            irqs: irqs.iter().map(|&h| Irq(h)).collect(),
            dma: dma.first().map(|&h| Dma(h)),
            io: io.iter().map(|&h| IoPorts(h)).collect(),
        },
    ))
}

/// An I/O port object: reads and writes of 1, 2 or 4 bytes at ports inside its range.
#[derive(Debug)]
pub struct IoPorts(pub Handle);

impl IoPorts {
    /// Reads `width` (1, 2 or 4) bytes at `port`.
    pub fn read(&self, port: u16, width: u8) -> Result<u32, Error> {
        ioport_read(self.0, port, width)
    }

    /// Writes the low `width` (1, 2 or 4) bytes of `value` at `port`.
    pub fn write(&self, port: u16, width: u8, value: u32) -> Result<(), Error> {
        ioport_write(self.0, port, width, value)
    }

    pub fn read8(&self, port: u16) -> Result<u8, Error> {
        // One byte read: fits.
        self.read(port, 1).map(|v| v as u8)
    }

    pub fn write8(&self, port: u16, value: u8) -> Result<(), Error> {
        self.write(port, 1, u32::from(value))
    }
}

impl Drop for IoPorts {
    fn drop(&mut self) {
        close(&[self.0]);
    }
}

/// An interrupt object (spec §6.3). See the module docs for the loop order.
#[derive(Debug)]
pub struct Irq(pub Handle);

impl Irq {
    /// Watches the interrupt on `port`: a packet with `key` comes once it fires (at once if it
    /// fired since the last [`Irq::ack`]). One packet per arming.
    pub fn arm(&self, port: Handle, key: u64) -> Result<(), Error> {
        wait_async(self.0, SIG_SIGNALED, port, key)
    }

    /// Clears the signal; how many interrupts arrived since the last acknowledgement.
    pub fn ack(&self) -> Result<u32, Error> {
        irq_ack(self.0)
    }
}

impl Drop for Irq {
    fn drop(&mut self) {
        close(&[self.0]);
    }
}

/// A DMA object (spec §6.7): pins memory objects so the device may read and write them.
#[derive(Debug)]
pub struct Dma(pub Handle);

impl Dma {
    /// Pins the memory object `vmo` of `size` bytes (whole pages; its size, as the driver
    /// made it: there is no size query) and returns each page's physical address. `Invalid`
    /// if `size` is smaller than the object (and as `dma_pin` says).
    pub fn pin(&self, vmo: Handle, size: u64) -> Result<Vec<u64>, Error> {
        let pages = usize::try_from(size.div_ceil(4096)).map_err(|_| Error::Invalid)?;
        let mut out = Vec::new();
        out.try_reserve_exact(pages).map_err(|_| Error::NoMemory)?;
        out.resize(pages, 0);
        let n = dma_pin(self.0, vmo, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    /// Releases `vmo`'s pin.
    pub fn unpin(&self, vmo: Handle) -> Result<(), Error> {
        dma_unpin(self.0, vmo)
    }
}

impl Drop for Dma {
    fn drop(&mut self) {
        close(&[self.0]);
    }
}

/// A device's registers: an MMIO memory object mapped (uncached, by the kernel) somewhere in
/// [`vm`]'s region, with volatile reads and writes. An offset outside the region, or not a
/// multiple of the width, is `Invalid` (register offsets often come from the device).
#[derive(Debug)]
pub struct Mmio {
    vmo: Handle,
    base: u64,
    size: u64,
}

impl Mmio {
    /// Maps the MMIO object `vmo` of `size` bytes (its BAR's size) readable and writable. The
    /// handle is the region's from then on (closed when it drops), or closed on an error.
    pub fn map(vmo: Handle, size: u64) -> Result<Mmio, Error> {
        match vm::map_anywhere(vmo, size, MAP_WRITE) {
            Ok(base) => Ok(Mmio { vmo, base, size }),
            Err(e) => {
                close(&[vmo]);
                Err(e)
            }
        }
    }

    /// The region's size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The address of `width` bytes at `offset`, if they lie inside and are aligned.
    fn at(&self, offset: u64, width: u64) -> Result<u64, Error> {
        let end = offset.checked_add(width).ok_or(Error::Invalid)?;
        if end > self.size || !offset.is_multiple_of(width) {
            return Err(Error::Invalid);
        }
        Ok(self.base + offset)
    }

    pub fn read8(&self, offset: u64) -> Result<u8, Error> {
        let at = self.at(offset, 1)?;
        // SAFETY: `at` lies inside the mapping, which lives as long as `self`.
        Ok(unsafe { core::ptr::read_volatile(at as *const u8) })
    }

    pub fn read16(&self, offset: u64) -> Result<u16, Error> {
        let at = self.at(offset, 2)?;
        // SAFETY: inside the mapping and 2-byte aligned (the base is page-aligned).
        Ok(unsafe { core::ptr::read_volatile(at as *const u16) })
    }

    pub fn read32(&self, offset: u64) -> Result<u32, Error> {
        let at = self.at(offset, 4)?;
        // SAFETY: inside the mapping and 4-byte aligned (the base is page-aligned).
        Ok(unsafe { core::ptr::read_volatile(at as *const u32) })
    }

    pub fn write8(&self, offset: u64, value: u8) -> Result<(), Error> {
        let at = self.at(offset, 1)?;
        // SAFETY: inside the mapping, which is writable and lives as long as `self`.
        unsafe { core::ptr::write_volatile(at as *mut u8, value) };
        Ok(())
    }

    pub fn write16(&self, offset: u64, value: u16) -> Result<(), Error> {
        let at = self.at(offset, 2)?;
        // SAFETY: inside the writable mapping and 2-byte aligned.
        unsafe { core::ptr::write_volatile(at as *mut u16, value) };
        Ok(())
    }

    pub fn write32(&self, offset: u64, value: u32) -> Result<(), Error> {
        let at = self.at(offset, 4)?;
        // SAFETY: inside the writable mapping and 4-byte aligned.
        unsafe { core::ptr::write_volatile(at as *mut u32, value) };
        Ok(())
    }
}

impl Drop for Mmio {
    fn drop(&mut self) {
        let _ = vm::unmap(self.base, self.size);
        close(&[self.vmo]);
    }
}

/// Raises the calling thread to its job's ceiling (spec §13.2; ruling F41): tries
/// [`PRIORITY_MAX`] and steps down while the kernel says `AccessDenied` (above the ceiling),
/// at most 32 steps, on one `thread_self` handle, closed at the end. Returns the priority it
/// set.
pub fn raise_priority() -> Result<u64, Error> {
    let me = thread_self()?.handle();
    let mut result = Err(Error::AccessDenied);
    for priority in (PRIORITY_MIN..=PRIORITY_MAX).rev() {
        match thread_set_priority(me, priority) {
            Ok(()) => {
                result = Ok(priority);
                break;
            }
            Err(Error::AccessDenied) => {}
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    close(&[me]);
    result
}

/// The most events an [`InputServer`] holds for one node between flushes; more are dropped.
const PENDING_MAX: usize = 1024;

/// One input node an [`InputServer`] serves.
struct Node {
    name: &'static str,
    /// Its one reader's connection key, if a reader is connected.
    reader: Option<u64>,
    /// Events pushed since the last flush.
    pending: Vec<InputEvent>,
    /// Whether events are being dropped (logged once per burst).
    dropping: bool,
}

/// What a connection the server accepted is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Conn {
    /// A node connection (opened with `NODE`; what the device manager binds at the node's
    /// path): opens on it with an empty path make readers of node `usize`.
    Node(usize),
    /// The reader of node `usize`.
    Reader(usize),
}

/// The [`Handler`] part of an [`InputServer`].
struct Input {
    nodes: Vec<Node>,
    conns: BTreeMap<u64, Conn>,
    log: Handle,
}

impl Handler for Input {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let node = match open.from {
            // On `outgoing` (the device manager publishing): by name.
            None => self
                .nodes
                .iter()
                .position(|n| n.name == open.path)
                .ok_or(NOT_FOUND)?,
            Some(conn) => match self.conns.get(&conn) {
                Some(&Conn::Node(i)) if open.path.is_empty() => i,
                Some(Conn::Node(_)) => return Err(NOT_FOUND),
                Some(Conn::Reader(_)) => return Err(UNSUPPORTED),
                None => return Err(UNAVAILABLE),
            },
        };
        if open.flags & dir::NODE != 0 {
            self.conns.insert(open.conn, Conn::Node(node));
            return Ok(kind::SERVICE);
        }
        // One reader at a time (spec §13.3): keystrokes include passwords.
        let n = &mut self.nodes[node];
        if n.reader.is_some() {
            return Err(BUSY);
        }
        n.reader = Some(open.conn);
        n.pending.clear();
        n.dropping = false;
        self.conns.insert(open.conn, Conn::Reader(node));
        Ok(kind::SERVICE)
    }

    fn request(&mut self, _: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        // The input protocol has events only.
        close(handles);
        let header = Header::decode(msg).ok()?;
        Some(Reply::status(&header, UNSUPPORTED))
    }

    fn closed(&mut self, conn: u64) {
        if let Some(Conn::Reader(i)) = self.conns.remove(&conn)
            && let Some(n) = self.nodes.get_mut(i)
            && n.reader == Some(conn)
        {
            n.reader = None;
            n.pending.clear();
        }
    }
}

/// Serves a driver's input nodes (spec §13.3) on its `outgoing` channel through
/// [`Server`](crate::serve::Server):
/// - **Opens** on `outgoing` name a node (`kbd`); with `NODE` they make the node connection
///   the device manager binds at the node's path, and an empty-path open on that connection
///   (what the namespace service forwards for `/dev/kbd0`) makes a reader. Each node has at
///   most one live reader: another open is `OnOpen { BUSY }` until the reader's channel
///   closes. Requests are `UNSUPPORTED`.
/// - **Events** are [`push`](InputServer::push)ed as the device produces them and written by
///   [`flush`](InputServer::flush) in `Events` messages of up to 64. A node without a reader
///   drops them. A reader whose queue is full (or whose job cannot pay for the message)
///   misses them: the drop is logged once per burst, and the connection stays open. Only
///   `PEER_CLOSED` closes a connection or `outgoing`; the server's own trouble stalls it
///   ([`Server`](crate::serve::Server)'s rules, Task 11).
pub struct InputServer {
    server: Server,
    input: Input,
    buf: Vec<u8>,
}

impl InputServer {
    /// Serves the nodes `names` on `outgoing`, watched on `port` (keys from
    /// [`serve::KEY_BASE`](crate::serve::KEY_BASE) up); logs through `log`. Create it once
    /// the device is up: opens wait in `outgoing` until then.
    pub fn new(
        port: Handle,
        outgoing: Handle,
        names: &[&'static str],
        log: Handle,
    ) -> Result<InputServer, Error> {
        let mut server = Server::new(port, outgoing)?;
        server.set_log(log);
        Ok(InputServer {
            server,
            input: Input {
                nodes: names
                    .iter()
                    .map(|&name| Node {
                        name,
                        reader: None,
                        pending: Vec::new(),
                        dropping: false,
                    })
                    .collect(),
                conns: BTreeMap::new(),
                log,
            },
            buf: vec![0u8; HEADER_LEN + 1 + 16 * MAX_EVENTS],
        })
    }

    /// Whether the packet key `key` is the server's.
    pub fn owns(&self, key: u64) -> bool {
        self.server.owns(key)
    }

    /// Handles one of the server's packets ([`InputServer::owns`]).
    pub fn dispatch(&mut self, packet: &Packet) {
        self.server.dispatch(packet, &mut self.input);
    }

    /// Queues `event` for node `node`'s reader until the next [`InputServer::flush`]; dropped
    /// if it has none (or too many are queued).
    pub fn push(&mut self, node: usize, event: InputEvent) {
        if let Some(n) = self.input.nodes.get_mut(node)
            && n.reader.is_some()
            && n.pending.len() < PENDING_MAX
        {
            n.pending.push(event);
        }
    }

    /// Writes every queued event to its reader, in messages of up to 64.
    pub fn flush(&mut self) {
        for node in &mut self.input.nodes {
            let Some(conn) = node.reader else {
                node.pending.clear();
                continue;
            };
            let pending = core::mem::take(&mut node.pending);
            for chunk in pending.chunks(MAX_EVENTS) {
                let sent = Events {
                    events: chunk.to_vec(),
                }
                .encode(&mut self.buf)
                .map_err(|_| Error::Invalid)
                .and_then(|n| self.server.send_event(conn, &self.buf[..n]));
                match sent {
                    Ok(()) => node.dropping = false,
                    // Gone: its `PEER_CLOSED` ends the connection.
                    Err(Error::PeerClosed) => break,
                    Err(e) => {
                        if !node.dropping {
                            node.dropping = true;
                            let _ = debug_format(
                                self.input.log,
                                format_args!(
                                    "{}: reader cannot take events ({e:?}); dropping them",
                                    node.name
                                ),
                            );
                        }
                        break;
                    }
                }
            }
            // Reuse the allocation.
            node.pending = pending;
            node.pending.clear();
        }
    }
}
