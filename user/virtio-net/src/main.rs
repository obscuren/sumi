//! The virtio network card driver (`virtio-net`, phase 11 networking spec §5.1), started by
//! `devd` for `pci:1af4:1041`. It moves raw Ethernet frames between the card and its one
//! client (`netd`) through the client's pool; it holds no namespace and no authority beyond
//! its own device.
//!
//! Bootstrap: `debug_log`; `outgoing` (its node `net` is opened through it); `device` (the
//! `DeviceInfo` message: an MMIO object per memory BAR, the MSI interrupt, the DMA object;
//! `devd` has reset the device and turned bus mastering on).
//!
//! 1. **Finding the device:** its virtio structures and MSI-X table from the configuration
//!    space `DeviceInfo` carries; its memory BARs, mapped. Every region the device names is
//!    checked against its BAR before it is touched (invariant NET2: the device is untrusted).
//! 2. **Bring-up** (virtio 1.x §3.1.1): reset; ACKNOWLEDGE; DRIVER; features `VERSION_1`
//!    (required), `MAC` and `STATUS` when offered, nothing else (`sumi_netdev::negotiate`);
//!    FEATURES_OK, read back; receiveq1 and transmitq1 of `min(64, queue_size)` entries, each
//!    in its own DMA-pinned page; MSI-X entry 0 for both queues, and for configuration changes
//!    when `STATUS` was accepted; the queues enabled; DRIVER_OK. The MAC address and link are
//!    read from the device configuration (a random local address without `MAC`). Logs
//!    `net0: mac <mac>, link <up|down>`. A device that refuses any step gets FAILED and the
//!    driver exits 2.
//! 3. **Serving** `net` on `outgoing`. The frame protocol and its rules are `sumi-netdev`'s
//!    (host-tested): one client; slots owned by one side at a time (NET3); events queued in
//!    order until the client's channel takes them.
//! 4. **The loop:** an interrupt → acknowledge → take what the device finished → read the link
//!    again (the configuration change shares the vector and no ISR register is read) → add
//!    waiting slots to the queues → notify → send events → re-arm. While events wait for room
//!    in the client's channel, the loop wakes every 10 ms to try again.
//! 5. **The client leaves:** the device is reset (its DMA stops) and only then is the pool
//!    unpinned; the queues are laid out afresh and the same bring-up runs again for the next
//!    client. If the reset does not finish, the pool stays pinned and the driver exits 5:
//!    `devd`'s DMA quarantine then turns bus mastering off before the frames go (X9, D2).
//! 6. **`STOP`** (shutdown spec §6.5): no new request is read; the frames being sent are
//!    finished; exit 0. It waits for the device without a deadline of its own: `devd` kills it
//!    after its `stop_wait` (1 s) if the device never finishes.
//!
//! While events wait for room in the client's channel, the loop wakes every 10 ms until they
//! are sent or the client leaves: bounded work, for as long as the client does not read.
//!
//! Exit codes: 1 a bootstrap handle is missing (or an `ns` one is there) or the device is not a
//! virtio network card; 2 the device refused its bring-up; 3 no port, memory or server; 4 the
//! port failed; 5 a reset after a client left did not finish.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use sumi_netdev::serve::{self as rules, Opens, Outbox};
use sumi_netdev::{
    CONFIG_LEN, Event, F_MAC, F_STATUS, LINK_UP, MAX_SLOTS, Nic, QUEUE_SIZE, RX, Release,
    SLOT_SIZE, TX, config, negotiate,
};
use sumi_proto::device::{BARS, BarKind, Bus, DeviceInfo};
use sumi_proto::{Status, from_error};
use sumi_rt::driver::{
    Dma, Irq, Mmio, VirtioCommon, holds_no_namespace, raise_priority, take_device,
};
use sumi_rt::serve::{self, Handler, OpenRequest, Server};
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, WAIT_FOREVER, bootstrap, clock_get, deadline_after,
    debug_format, debug_write, handle_close, lifecycle, port_create, port_wait, random_get, vm,
    vmo_create,
};
use sumi_virtio::pci::{Caps, Region};
use sumi_virtio::queue::{PAGE, SplitQueue};
use sumi_virtio::{NO_VECTOR, common, status};

const MS: u64 = 1_000_000;
/// How long the device may take to reset.
const RESET_NS: u64 = 100 * MS;
/// How soon events waiting for room in the client's channel are tried again.
const RETRY_NS: u64 = 10 * MS;
/// How often at most a growing drop count is logged.
const DROP_LOG_NS: u64 = 1000 * MS;
/// The port key of the interrupt; the server's keys are from `serve::KEY_BASE` up.
const KEY_IRQ: u64 = 1;
/// The port key of its lifecycle channel (shutdown spec §6.5): below the server's.
const KEY_LIFECYCLE: u64 = 1 << 61;
/// How often the device configuration is read again while it changes under the reader.
const GENERATION_TRIES: usize = 8;
/// An MSI-X table entry: message address (low, high), data, vector control (bit 0: masked).
const MSIX_ENTRY: u64 = 16;
/// The largest pool pinned: [`MAX_SLOTS`] slots of [`SLOT_SIZE`] bytes.
const POOL_MAX_BYTES: u64 = MAX_SLOTS as u64 * SLOT_SIZE as u64;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Why the bring-up stopped.
struct Refused(&'static str);

impl From<Error> for Refused {
    fn from(_: Error) -> Refused {
        Refused("a register access failed")
    }
}

/// The device's mapped memory BARs, by BAR index, and the BARs' sizes (the mappings are
/// rounded up to a page; the device's regions must fit the BAR itself).
struct Bars {
    mapped: [Option<Mmio>; BARS],
    sizes: [u64; BARS],
}

impl Bars {
    /// Maps the MMIO objects `mmio` (one per memory BAR of `info`, in BAR order).
    fn map(info: &DeviceInfo, mmio: Vec<Handle>) -> Result<Bars, Error> {
        let mut mapped: [Option<Mmio>; BARS] = Default::default();
        let mut objects = mmio.into_iter();
        let mut result = Ok(());
        for (bar, slot) in info.bars.iter().zip(&mut mapped) {
            if !matches!(bar.kind, BarKind::Mem32 | BarKind::Mem64) {
                continue;
            }
            let Some(vmo) = objects.next() else {
                result = Err(Error::Invalid);
                break;
            };
            // `devd` made the object the BAR's size rounded up to a page.
            let size = bar.size.checked_next_multiple_of(PAGE as u64);
            match size.ok_or(Error::Invalid).and_then(|s| Mmio::map(vmo, s)) {
                Ok(m) => *slot = Some(m),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        // Any object left over (a message that miscounted) is closed.
        let rest: Vec<Handle> = objects.collect();
        close(&rest);
        let sizes = info.bars.map(|b| b.size);
        result.map(|()| Bars { mapped, sizes })
    }

    /// The mapped BAR holding `region` and the region's offset in it, if the region lies
    /// inside the BAR (its size, not the page-rounded mapping's) and is at least `min` bytes.
    fn region(&self, region: &Region, min: u32) -> Option<(&Mmio, u64)> {
        let i = usize::from(region.bar);
        let mmio = self.mapped.get(i)?.as_ref()?;
        (region.fits(*self.sizes.get(i)?) && region.length >= min)
            .then_some((mmio, u64::from(region.offset)))
    }
}

/// The common configuration's `device_status`.
fn device_status(common: &VirtioCommon) -> Result<u8, Error> {
    common.read8(common::DEVICE_STATUS)
}

/// Sets `bits` in `device_status`.
fn add_status(common: &VirtioCommon, bits: u8) -> Result<(), Error> {
    let now = device_status(common)?;
    common.write8(common::DEVICE_STATUS, now | bits)
}

/// Writes MSI-X table entry 0 with `info.msi`'s message and unmasks it.
fn msix_entry(bars: &Bars, caps: &Caps, info: &DeviceInfo) -> Result<(), Refused> {
    let msi = info.msi.ok_or(Refused("no MSI message"))?;
    let table = Region {
        bar: caps.msix.table_bar,
        offset: caps.msix.table_offset,
        // Entry 0 only.
        length: MSIX_ENTRY as u32,
    };
    let (mmio, at) = bars
        .region(&table, MSIX_ENTRY as u32)
        .ok_or(Refused("its MSI-X table lies outside its BAR"))?;
    // The halves of the address.
    mmio.write32(at, msi.address as u32)?;
    mmio.write32(at + 4, (msi.address >> 32) as u32)?;
    mmio.write32(at + 8, msi.data)?;
    mmio.write32(at + 12, 0)?;
    Ok(())
}

/// The device: its registers, the features it took, and where each queue is notified.
struct Device<'a> {
    bars: &'a Bars,
    caps: Caps,
    info: DeviceInfo,
    common: VirtioCommon<'a>,
    features: u64,
    /// Reading this register deasserts the level on INTx transports.
    isr: Option<(&'a Mmio, u64)>,
    /// The device configuration, if `MAC` or `STATUS` was accepted, and its readable length.
    config: Option<(&'a Mmio, u64, u32)>,
    /// The register and offset notifying [`RX`] and [`TX`].
    notify: [(&'a Mmio, u64); 2],
}

impl<'a> Device<'a> {
    /// Finds the common configuration and resets the device (no features or queues yet).
    fn find(bars: &'a Bars, caps: Caps, info: DeviceInfo) -> Result<Device<'a>, Refused> {
        let (mmio, offset) = bars
            .region(&caps.common, common::LEN)
            .ok_or(Refused("no common configuration inside its BAR"))?;
        let common = VirtioCommon::new(mmio, offset).ok_or(Refused("no common configuration"))?;
        let isr = match info.msi {
            None => Some(
                bars.region(&caps.isr, 1)
                    .ok_or(Refused("no ISR inside its BAR"))?,
            ),
            Some(_) => None,
        };
        let device = Device {
            bars,
            caps,
            info,
            common,
            features: 0,
            isr,
            config: None,
            notify: [(mmio, 0); 2],
        };
        if !device.reset() {
            return Err(Refused("it does not reset"));
        }
        Ok(device)
    }

    /// Resets the device (its DMA stops); false if it does not finish in time.
    fn reset(&self) -> bool {
        sumi_virtio::reset(&self.common, clock_get, deadline_after(RESET_NS)).is_ok()
    }

    /// The first steps after a reset: status bits and features. On a later bring-up the
    /// device must take the same features as the first time.
    fn negotiate(&mut self) -> Result<(), Refused> {
        let common = &self.common;
        add_status(common, status::ACKNOWLEDGE)?;
        add_status(common, status::DRIVER)?;
        let features = negotiate(common.offered_features()?).ok_or(Refused("not modern"))?;
        if self.features != 0 && features != self.features {
            return Err(Refused("its features changed"));
        }
        common.accept_features(features)?;
        add_status(common, status::FEATURES_OK)?;
        if device_status(common)? & status::FEATURES_OK == 0 {
            return Err(Refused("it refuses the features"));
        }
        self.features = features;
        let wanted = if features & F_STATUS != 0 {
            CONFIG_LEN
        } else if features & F_MAC != 0 {
            6
        } else {
            0
        };
        self.config = match wanted {
            0 => None,
            n => {
                let (mmio, at) = self
                    .bars
                    .region(&self.caps.device, n)
                    .ok_or(Refused("no device configuration inside its BAR"))?;
                Some((mmio, at, n))
            }
        };
        Ok(())
    }

    /// The size queue `index` offers (0: none).
    fn offered(&self, index: u16) -> Result<u16, Refused> {
        self.common.write16(common::QUEUE_SELECT, index)?;
        Ok(self.common.read16(common::QUEUE_SIZE)?)
    }

    /// The rest of the bring-up: both queues (their sizes, rings and vectors), the
    /// configuration vector, the queues enabled, DRIVER_OK.
    fn start(&mut self, rx: &SplitQueue, tx: &SplitQueue) -> Result<(), Refused> {
        let msi = self.info.msi.is_some();
        if msi {
            msix_entry(self.bars, &self.caps, &self.info)?;
        }
        let common = &self.common;
        for (index, queue) in [(RX, rx), (TX, tx)] {
            common.write16(common::QUEUE_SELECT, index)?;
            let offered = common.read16(common::QUEUE_SIZE)?;
            if offered == 0 || queue.size() > offered {
                return Err(Refused("a queue is smaller than before"));
            }
            common.write16(common::QUEUE_SIZE, queue.size())?;
            common.write64(common::QUEUE_DESC, queue.desc_phys())?;
            common.write64(common::QUEUE_DRIVER, queue.avail_phys())?;
            common.write64(common::QUEUE_DEVICE, queue.used_phys())?;
            if msi {
                common.write16(common::QUEUE_MSIX_VECTOR, 0)?;
                if common.read16(common::QUEUE_MSIX_VECTOR)? != 0 {
                    return Err(Refused("it takes no MSI-X vector for a queue"));
                }
            }
            let notify_off = common.read16(common::QUEUE_NOTIFY_OFF)?;
            let notify = self
                .caps
                .notify_at(notify_off)
                .and_then(|at| Some((self.bars.region(&self.caps.notify, 2)?.0, at)))
                .ok_or(Refused("its notify address lies outside the notify region"))?;
            if !notify.1.is_multiple_of(2) {
                // An odd `notify_off_multiplier` (virtio forbids it): a 16-bit write fails.
                return Err(Refused("its notify address is odd"));
            }
            self.notify[usize::from(index)] = notify;
        }
        if msi {
            // A link change interrupts too when the device reports it.
            let vector = if self.features & F_STATUS != 0 {
                0
            } else {
                NO_VECTOR
            };
            common.write16(common::CONFIG_MSIX_VECTOR, vector)?;
            if vector == 0 && common.read16(common::CONFIG_MSIX_VECTOR)? != 0 {
                return Err(Refused("it takes no MSI-X vector for its configuration"));
            }
        }
        // The device must see the rings zeroed (`SplitQueue::new`) before a queue is enabled.
        fence(Ordering::Release);
        for index in [RX, TX] {
            common.write16(common::QUEUE_SELECT, index)?;
            common.write16(common::QUEUE_ENABLE, 1)?;
        }
        add_status(common, status::DRIVER_OK)?;
        Ok(())
    }

    /// The device configuration's first bytes, read again while `config_generation` changes
    /// under the read (zeros past what the accepted features let it read).
    fn config_bytes(&self) -> Result<[u8; 8], Refused> {
        let mut bytes = [0u8; 8];
        let Some((mmio, at, len)) = self.config else {
            return Ok(bytes);
        };
        for _ in 0..GENERATION_TRIES {
            let before = self.common.read8(common::CONFIG_GENERATION)?;
            for (i, b) in bytes.iter_mut().enumerate().take(len as usize) {
                *b = mmio.read8(at + i as u64)?;
            }
            if self.common.read8(common::CONFIG_GENERATION)? == before {
                return Ok(bytes);
            }
        }
        Err(Refused("its configuration never settles"))
    }

    /// The link as the configuration says now (always up without `STATUS`), or `None` if the
    /// configuration cannot be read.
    fn link(&self) -> Option<bool> {
        if self.features & F_STATUS == 0 {
            return Some(true);
        }
        let b = self.config_bytes().ok()?;
        Some(u16::from_le_bytes([b[6], b[7]]) & LINK_UP != 0)
    }

    /// Notifies both queues; false if a write failed.
    fn notify(&self) -> bool {
        // The device must see the available index (a write to memory) before the notify (a write
        // to its register), or it finds the queue empty and nothing notifies it again. aarch64
        // keeps no order between the two without a barrier: this is a `dmb ish`. x86 keeps
        // stores in order, so there it holds back only the compiler. `publish`'s own fence comes
        // before the index write and does not order it.
        fence(Ordering::Release);
        let mut ok = true;
        for (index, (mmio, at)) in [RX, TX].into_iter().zip(self.notify) {
            ok &= mmio.write16(at, index).is_ok();
        }
        ok
    }

    /// Marks the device FAILED (after a refused step).
    fn fail(&self) {
        let _ = add_status(&self.common, status::FAILED);
    }
}

/// What the server hands requests to: the frame rules over the device.
struct Driver<'a> {
    nic: Nic<'static, Handle>,
    opens: Opens,
    outbox: Outbox,
    events: Vec<Event>,
    client: Option<u64>,
    device: Device<'a>,
    dma: &'a Dma,
    release: Vec<Release<Handle>>,
    log: Handle,
    /// Set when the driver must exit with this code (a reset or a bring-up failed).
    exit: Option<i64>,
    /// The drop count last logged, and when.
    dropped_logged: (u64, u64),
    /// An unpin or a notify failed (each logged once).
    unpin_failed: bool,
    notify_failed: bool,
}

impl Driver<'_> {
    /// Lets go of every released object: unpins (pinned ones) and closes it.
    fn release_all(&mut self) {
        for r in self.release.drain(..) {
            let h = match r {
                Release::Close(h) => h,
                Release::Unpin(h) => {
                    if let Err(e) = self.dma.unpin(h)
                        && !core::mem::replace(&mut self.unpin_failed, true)
                    {
                        let _ = debug_format(self.log, format_args!("unpin failed: {e:?}"));
                    }
                    h
                }
            };
            let _ = handle_close(h);
        }
    }

    /// Adds waiting slots to the queues (notifying the device), then logs a grown drop count
    /// (at most once a second).
    fn pump(&mut self) {
        if self.nic.pump()
            && !self.device.notify()
            && !core::mem::replace(&mut self.notify_failed, true)
        {
            let _ = debug_write(self.log, "net0: notify failed");
        }
        let dropped = self.nic.info().rx_dropped;
        let (last, at) = self.dropped_logged;
        let now = clock_get();
        if dropped > last && now.saturating_sub(at) >= DROP_LOG_NS {
            let _ = debug_format(self.log, format_args!("net0: {dropped} frames dropped"));
            self.dropped_logged = (dropped, now);
        }
    }

    /// Takes what the device finished and the link as it is now, and queues the events.
    fn service(&mut self) {
        self.nic.complete(&mut self.events);
        if let Some(up) = self.device.link() {
            self.nic.link(up, &mut self.events);
        }
        self.outbox.push(&mut self.events);
    }

    /// Sends waiting events to the client; true if none is left waiting.
    fn flush(&mut self, server: &Server) -> bool {
        match self.client {
            Some(conn) => {
                let nic = &mut self.nic;
                self.outbox
                    .flush(|bytes| server.send_event(conn, bytes), |e| nic.delivered(e))
            }
            None => {
                self.outbox.clear();
                true
            }
        }
    }
}

impl Handler for Driver<'_> {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let kind = self
            .opens
            .open(&mut self.nic, open.from, open.conn, open.path, open.flags)?;
        if open.from.is_some() {
            self.client = Some(open.conn);
        }
        Ok(kind)
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        _: &MsgInfo,
        handles: &[Handle],
    ) -> Option<serve::Reply> {
        let dma = self.dma;
        // At most POOL_MAX_BYTES: a larger object is the kernel's `Invalid`.
        let pin = |&vmo: &Handle| dma.pin(vmo, POOL_MAX_BYTES).map_err(from_error);
        let reply = rules::request(
            &mut self.nic,
            conn,
            msg,
            handles.to_vec(),
            pin,
            &mut self.release,
        );
        self.release_all();
        reply.map(|bytes| serve::Reply {
            bytes,
            handles: Vec::new(),
        })
    }

    fn closed(&mut self, conn: u64) {
        self.opens.closed(conn);
        if self.client != Some(conn) {
            return;
        }
        self.client = None;
        self.outbox.clear();
        let device = &self.device;
        if !self.nic.closed(conn, || device.reset(), &mut self.release) {
            let _ = debug_write(self.log, "net0: reset failed, exiting");
            self.exit = Some(5);
            return;
        }
        self.release_all();
        let (rx, tx) = self.nic.queues();
        let (rx, tx) = (&*rx, &*tx);
        let again = self
            .device
            .negotiate()
            .and_then(|()| self.device.start(rx, tx));
        match again {
            Ok(()) => {
                // The link as it is after the reset, for the next client's `GetInfo` (no client
                // to tell: the events are dropped).
                if let Some(up) = self.device.link() {
                    self.nic.link(up, &mut Vec::new());
                }
                let _ = debug_write(self.log, "net0: client gone; device reset");
            }
            Err(Refused(why)) => {
                self.device.fail();
                let _ = debug_format(self.log, format_args!("device refused: {why}"));
                self.exit = Some(2);
            }
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    if !holds_no_namespace(&mut boot) {
        let _ = debug_write(
            log,
            "started with an ns connection: a driver must have none",
        );
        return 1;
    }
    let Some(outgoing) = boot.take("outgoing") else {
        let _ = debug_write(log, "missing outgoing");
        return 1;
    };
    let (info, handles) = match take_device(&mut boot) {
        Ok(d) => d,
        Err(e) => {
            let _ = debug_format(log, format_args!("no device: {e:?}"));
            return 1;
        }
    };
    let config_space = match info.bus {
        Bus::Pci {
            vendor: 0x1af4,
            device: 0x1041,
            config,
            ..
        } => config,
        _ => {
            let _ = debug_write(log, "not a virtio network card");
            return 1;
        }
    };
    let mut irqs = handles.irqs.into_iter();
    let (Some(irq), None, Some(dma)) = (irqs.next(), irqs.next(), handles.dma) else {
        let _ = debug_write(log, "not one interrupt and a DMA object");
        return 1;
    };
    let caps = match Caps::parse(|offset| config_space[usize::from(offset / 4)]) {
        Ok(c) => c,
        Err(e) => {
            let _ = debug_format(log, format_args!("capabilities: {e:?}"));
            return 1;
        }
    };
    let bars = match Bars::map(&info, handles.mmio) {
        Ok(b) => b,
        Err(e) => {
            let _ = debug_format(log, format_args!("cannot map the BARs: {e:?}"));
            return 3;
        }
    };
    let Some((pages, phys)) = queue_pages(&dma) else {
        let _ = debug_write(log, "no memory for the queues");
        return 3;
    };
    let (nic, device) = match bring_up(&bars, caps, info, pages, phys) {
        Ok(d) => d,
        Err(Refused(why)) => {
            let _ = debug_format(log, format_args!("device refused: {why}"));
            return 2;
        }
    };
    let _ = debug_format(
        log,
        format_args!(
            "net0: mac {}, link {}",
            nic.mac(),
            if nic.link_up() { "up" } else { "down" }
        ),
    );
    if let Err(e) = raise_priority() {
        let _ = debug_format(log, format_args!("cannot raise priority: {e:?}"));
    }
    let driver = Driver {
        nic,
        opens: Opens::default(),
        outbox: Outbox::default(),
        events: Vec::new(),
        client: None,
        device,
        dma: &dma,
        release: Vec::new(),
        log,
        exit: None,
        dropped_logged: (0, 0),
        unpin_failed: false,
        notify_failed: false,
    };
    serve_net(log, outgoing, irq, driver, lifecycle::take())
}

/// The first bring-up (see the module docs): the device found and reset, features, both
/// queues laid out in `pages` (which the device reaches at `phys`), the address and link.
fn bring_up<'a>(
    bars: &'a Bars,
    caps: Caps,
    info: DeviceInfo,
    pages: [&'static mut [u8; PAGE]; 2],
    phys: [u64; 2],
) -> Result<(Nic<'static, Handle>, Device<'a>), Refused> {
    let mut device = Device::find(bars, caps, info)?;
    let result = (|| {
        device.negotiate()?;
        let [rx_page, tx_page] = pages;
        let sizes = [device.offered(RX)?, device.offered(TX)?];
        if sizes.contains(&0) {
            return Err(Refused("it lacks a queue"));
        }
        // A power of two no larger than either (the queue rounds down).
        let rx = SplitQueue::new(sizes[0].min(QUEUE_SIZE), rx_page, phys[0]);
        let tx = SplitQueue::new(sizes[1].min(QUEUE_SIZE), tx_page, phys[1]);
        device.start(&rx, &tx)?;
        let mut random = [0u8; 6];
        let _ = random_get(&mut random);
        let (mac, link) = config(device.features, device.config_bytes()?, random);
        Ok(Nic::new(rx, tx, mac, link))
    })();
    match result {
        Ok(nic) => Ok((nic, device)),
        Err(why) => {
            device.fail();
            Err(why)
        }
    }
}

/// Two pages for the two queues: mapped, and pinned to `dma`. Their memory and physical
/// addresses, or `None`.
fn queue_pages(dma: &Dma) -> Option<([&'static mut [u8; PAGE]; 2], [u64; 2])> {
    let size = 2 * PAGE as u64;
    let vmo = vmo_create(size).ok()?;
    let mapped = vm::map_anywhere(vmo, size, MAP_WRITE);
    let pinned = mapped.and_then(|_| dma.pin(vmo, size));
    let (Ok(base), Ok(phys)) = (mapped, pinned) else {
        if let Ok(base) = mapped {
            let _ = vm::unmap(base, size);
        }
        close(&[vmo]);
        return None;
    };
    let [first, second] = phys[..] else {
        let _ = dma.unpin(vmo);
        let _ = vm::unmap(base, size);
        close(&[vmo]);
        return None;
    };
    // The object stays mapped and pinned for the driver's life (its handle is never closed).
    // SAFETY: `base` is the start of a fresh, writable, page-aligned 8 KiB mapping that is
    // never unmapped, and nothing else in the program refers to it: the two halves are
    // disjoint pages, each borrowed once, for the rest of the program. The device reaches
    // them by DMA, which `SplitQueue` allows for (volatile accesses).
    let pages = unsafe {
        [
            &mut *(base as *mut [u8; PAGE]),
            &mut *((base + PAGE as u64) as *mut [u8; PAGE]),
        ]
    };
    Some((pages, [first, second]))
}

/// Serves the card until the port fails or a `STOP` (see the module docs).
fn serve_net(
    log: Handle,
    outgoing: Handle,
    irq: Irq,
    mut driver: Driver,
    own: Option<Handle>,
) -> i64 {
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return 3;
    };
    if let Err(e) = irq.arm(port, KEY_IRQ) {
        let _ = debug_format(log, format_args!("cannot watch the interrupt: {e:?}"));
        return 3;
    }
    let mut server = match Server::new(port, outgoing) {
        Ok(s) => s,
        Err(e) => {
            let _ = debug_format(log, format_args!("cannot serve: {e:?}"));
            return 3;
        }
    };
    server.set_log(log);
    if let Some(own) = own
        && let Err(e) = lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }
    let mut waiting = false;
    loop {
        let deadline = if waiting {
            deadline_after(RETRY_NS)
        } else {
            WAIT_FOREVER
        };
        match port_wait(port, deadline) {
            Ok(packet) => {
                if let (KEY_LIFECYCLE, Some(own)) = (packet.key, own) {
                    if lifecycle::read_stop(own).is_some() {
                        return finish(port, &irq, &mut server, &mut driver);
                    }
                    // Not a `STOP`: dropped; watch for the next message.
                    let _ = lifecycle::watch(own, port, KEY_LIFECYCLE);
                } else if packet.key == KEY_IRQ {
                    if let Some((mmio, offset)) = driver.device.isr {
                        let _ = mmio.read8(offset);
                    }
                    let _ = irq.ack();
                    driver.service();
                    driver.pump();
                    if let Err(e) = irq.arm(port, KEY_IRQ) {
                        let _ = debug_format(log, format_args!("cannot re-arm: {e:?}"));
                        return 4;
                    }
                } else if server.owns(packet.key) {
                    server.dispatch(&packet, &mut driver);
                    if let Some(code) = driver.exit {
                        return code;
                    }
                    driver.pump();
                }
            }
            Err(Error::TimedOut) => {}
            Err(e) => {
                let _ = debug_format(log, format_args!("port_wait failed: {e:?}"));
                return 4;
            }
        }
        waiting = !driver.flush(&server);
    }
}

/// After a `STOP`: no new request is read; the frames being sent are finished (completed by
/// the device), then exit 0. Returns 4 if the port fails.
fn finish(port: Handle, irq: &Irq, server: &mut Server, driver: &mut Driver) -> i64 {
    loop {
        driver.pump();
        let _ = driver.flush(server);
        if driver.nic.in_flight().1 == 0 {
            return 0;
        }
        match port_wait(port, WAIT_FOREVER) {
            Ok(p) if p.key == KEY_IRQ => {
                if let Some((mmio, offset)) = driver.device.isr {
                    let _ = mmio.read8(offset);
                }
                let _ = irq.ack();
                driver.service();
                if irq.arm(port, KEY_IRQ).is_err() {
                    return 4;
                }
            }
            // Anything else (a new request, a connection) is not read.
            Ok(_) => {}
            Err(_) => return 4,
        }
    }
}
