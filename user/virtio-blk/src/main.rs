//! The virtio block device driver (`virtio-blk`, spec §13.5), started by `devd` for
//! `pci:1af4:1042`: the system disk (`/dev/blk0`) and the export disk (`/dev/blk1`, KuraFS
//! 6K-1), one instance each.
//!
//! Arguments: none, or `end-on-change` (`sumi_blk::END_ON_CHANGE`; only the export disk's
//! section in `drivers.conf` gives it): the driver then watches its medium (step 2). Anything
//! else ends it with code 1.
//!
//! Bootstrap: `debug_log`; `outgoing` (its node `blk` is opened through it); `device` (the
//! `DeviceInfo` message: an MMIO object per memory BAR, the MSI interrupt, the DMA object;
//! `devd` has reset the device and turned bus mastering on).
//!
//! 1. **Finding the device:** its virtio structures and MSI-X table, from the configuration
//!    space `DeviceInfo` carries (`sumi_virtio::pci::Caps`); its memory BARs, mapped. Every
//!    region the device names is checked against its BAR before it is touched, and the notify
//!    address with overflow checks (carried item 1: the device is untrusted).
//! 2. **Bring-up** (virtio 1.x §3.1.1): reset (`sumi_virtio::reset`, the one reset of ruling
//!    F39); ACKNOWLEDGE; DRIVER; features: `VERSION_1` (required), `FLUSH` and `RO` when
//!    offered; FEATURES_OK, read back; queue 0 of `min(64, queue_size)` entries, its rings in
//!    one DMA-pinned page and the request headers in a second; MSI-X entry 0 written from
//!    `DeviceInfo.msi` and unmasked, `queue_msix_vector = 0` (read back),
//!    `config_msix_vector = NO_VECTOR` (0 with `end-on-change`: the configuration's changes
//!    share the queue's vector, as virtio 1.x allows; if the device does not take it, it stays
//!    `NO_VECTOR` and the changes are seen at the next request); the queue enabled; DRIVER_OK.
//!    Logs `N sectors of 512 bytes` (its log tag names the disk's driver). The medium generation
//!    `GetInfo` reports (invariant D17) is the monotonic clock now. A device that refuses any
//!    step gets FAILED and the driver exits with code 2.
//!
//!    **The medium** (KuraFS 6K-1, invariant D17; `end-on-change` only): virtio-blk's one
//!    signal about its medium is a configuration change (`capacity`; QEMU's `block_resize`).
//!    Before every message it serves and before it sends waiting requests to the device, the
//!    driver reads `config_generation`; once it moved, it reads `capacity` again, moves the
//!    generation on and ends every client (`sumi_blk::Blk::medium_changed`: their waiting
//!    requests are dropped, never sent to the new medium), closing their connections, and logs
//!    `medium changed: N sectors; K clients ended`. A driver without the argument never reads
//!    the configuration again: the system disk behaves as before 6K-1. Nothing here sees a
//!    backing file swapped with its size unchanged: virtio-blk does not signal it.
//! 3. **Serving** `blk` on `outgoing` (`serve::Server`; the rules are `sumi-blk`'s,
//!    host-tested): raises its thread to its job's ceiling, arms the interrupt, and only then
//!    reads `outgoing`. The disk is held by one writer alone or by readers (KuraFS 6J-5,
//!    `sumi_blk::Blk::open`): an open with `WRITE` is `BUSY` while any client is there, and
//!    every open is `BUSY` while a writer is, until its last request in flight completes.
//!    Requests that go to the device are answered when they complete, in completion order
//!    ([`Server::send_reply`]).
//! 4. **The loop** (spec §6.3): an interrupt's packet → acknowledge → take every finished
//!    request (replies, objects to unpin) → send waiting requests → notify → re-arm.
//!
//! 5. **`STOP`** (shutdown spec §6.5; `lifecycle`): it takes no new request (`outgoing` and the
//!    connections are no longer read), finishes the ones it holds (the waiting ones are sent to
//!    the device as the queue frees, every one is completed and answered), and exits 0. A
//!    request already in the device is completed, never abandoned.
//!
//! Exit codes: 1 a bootstrap handle is missing (or an `ns` one is there: a driver must have
//! none) or the device is not a virtio block device's;
//! 2 the device refused its bring-up; 3 no port, memory or server; 4 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

use sumi_blk::{
    Blk, Disk, MAX_OBJECT_BYTES, QUEUE_SIZE, Release, SECTOR, end_on_change, negotiate,
};
use sumi_proto::device::{BARS, BarKind, Bus, DeviceInfo};
use sumi_proto::dir;
use sumi_proto::{Status, from_error};
use sumi_rt::driver::{
    Dma, Irq, Mmio, VirtioCommon, holds_no_namespace, raise_priority, take_device,
};
use sumi_rt::serve::{self, Handler, OpenRequest, Server};
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, WAIT_FOREVER, bootstrap, clock_get, deadline_after,
    debug_format, debug_write, handle_close, lifecycle, port_create, port_wait, vm, vmo_create,
};
use sumi_virtio::pci::{Caps, Region};
use sumi_virtio::queue::{PAGE, SplitQueue};
use sumi_virtio::{NO_VECTOR, common, status};

const MS: u64 = 1_000_000;
/// How long the device may take to reset.
const RESET_NS: u64 = 100 * MS;
/// The port key of the queue's interrupt; the server's keys are from `serve::KEY_BASE` up.
const KEY_IRQ: u64 = 1;
/// The port key of its lifecycle channel (shutdown spec §6.5): below the server's.
const KEY_LIFECYCLE: u64 = 1 << 61;
/// The device configuration's `capacity` (64 bits, in 512-byte sectors).
const CAPACITY: u64 = 0;
/// How often the device configuration is read again while it changes under the reader.
const GENERATION_TRIES: usize = 8;
/// An MSI-X table entry: message address (low, high), data, vector control (bit 0: masked).
const MSIX_ENTRY: u64 = 16;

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
    /// inside the BAR (its size, not the page-rounded mapping's: the rest of the page may be
    /// another device's) and is at least `min` bytes long.
    fn region(&self, region: &Region, min: u32) -> Option<(&Mmio, u64)> {
        let i = usize::from(region.bar);
        let mmio = self.mapped.get(i)?.as_ref()?;
        (region.fits(*self.sizes.get(i)?) && region.length >= min)
            .then_some((mmio, u64::from(region.offset)))
    }
}

/// The device after bring-up.
struct Device<'a> {
    /// The register that notifies queue 0, and its offset there.
    notify: (&'a Mmio, u64),
    /// Reading this register deasserts the level on INTx transports.
    isr: Option<(&'a Mmio, u64)>,
    disk: Disk,
    /// With `end-on-change` (module docs, step 2): what the medium watch reads.
    watch: Option<Watch<'a>>,
}

/// The registers the medium watch reads (module docs, step 2), and the `config_generation`
/// the bring-up's capacity read settled at.
struct Watch<'a> {
    common: VirtioCommon<'a>,
    /// The device configuration (`capacity` at [`CAPACITY`]) and its offset.
    config: (&'a Mmio, u64),
    generation: u8,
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

/// The 64-bit feature word the device offers.
fn offered_features(common: &VirtioCommon) -> Result<u64, Error> {
    common.write32(common::DEVICE_FEATURE_SELECT, 0)?;
    let low = common.read32(common::DEVICE_FEATURE)?;
    common.write32(common::DEVICE_FEATURE_SELECT, 1)?;
    let high = common.read32(common::DEVICE_FEATURE)?;
    Ok(u64::from(high) << 32 | u64::from(low))
}

/// Writes the 64-bit feature word the driver accepts.
fn accept_features(common: &VirtioCommon, features: u64) -> Result<(), Error> {
    common.write32(common::DRIVER_FEATURE_SELECT, 0)?;
    // The halves of a u64.
    common.write32(common::DRIVER_FEATURE, features as u32)?;
    common.write32(common::DRIVER_FEATURE_SELECT, 1)?;
    common.write32(common::DRIVER_FEATURE, (features >> 32) as u32)
}

/// Reads the 64-bit `capacity` at `offset` of the device configuration in `mmio`, again while
/// `config_generation` changes under the read (at most [`GENERATION_TRIES`] times). The
/// capacity and the `config_generation` it was read under (6K-1b: the bring-up keeps that
/// one, so a change just after the read is seen by the medium watch, never taken as seen).
fn capacity(common: &VirtioCommon, mmio: &Mmio, offset: u64) -> Result<(u64, u8), Refused> {
    for _ in 0..GENERATION_TRIES {
        let before = common.read8(common::CONFIG_GENERATION)?;
        let low = mmio.read32(offset + CAPACITY)?;
        let high = mmio.read32(offset + CAPACITY + 4)?;
        if common.read8(common::CONFIG_GENERATION)? == before {
            return Ok((u64::from(high) << 32 | u64::from(low), before));
        }
    }
    Err(Refused("its configuration never settles"))
}

/// Brings the device up (see the module docs): its features negotiated, its queue 0 of
/// `min(64, queue_size)` entries laid out in `page` (which the device reaches at `phys`), its
/// MSI-X entry 0 aimed at `info.msi`. The device and its queue.
fn bring_up<'a>(
    bars: &'a Bars,
    caps: &Caps,
    info: &DeviceInfo,
    page: &'static mut [u8; PAGE],
    phys: u64,
    watch: bool,
) -> Result<(Device<'a>, SplitQueue<'static>), Refused> {
    let (mmio, offset) = bars
        .region(&caps.common, common::LEN)
        .ok_or(Refused("no common configuration inside its BAR"))?;
    let common = VirtioCommon::new(mmio, offset).ok_or(Refused("no common configuration"))?;
    sumi_virtio::reset(&common, clock_get, deadline_after(RESET_NS))
        .map_err(|_| Refused("it does not reset"))?;
    let isr = if info.msi.is_none() {
        Some(
            bars.region(&caps.isr, 1)
                .ok_or(Refused("no ISR inside its BAR"))?,
        )
    } else {
        None
    };
    let result = set_up(&common, bars, caps, info, page, phys, watch);
    match result {
        Ok((notify, disk, queue, config)) => {
            // `new` succeeded on the same region above.
            let watch = config.and_then(|(config, generation)| {
                Some(Watch {
                    common: VirtioCommon::new(mmio, offset)?,
                    config,
                    generation,
                })
            });
            Ok((
                Device {
                    notify,
                    disk,
                    isr,
                    watch,
                },
                queue,
            ))
        }
        Err(why) => {
            let _ = add_status(&common, status::FAILED);
            Err(why)
        }
    }
}

/// The steps of [`bring_up`] after the reset, on `common` (see there); with `watch`, also the
/// device configuration for the medium watch and its `config_generation` now.
#[allow(clippy::type_complexity)]
fn set_up<'a>(
    common: &VirtioCommon,
    bars: &'a Bars,
    caps: &Caps,
    info: &DeviceInfo,
    page: &'static mut [u8; PAGE],
    phys: u64,
    watch: bool,
) -> Result<
    (
        (&'a Mmio, u64),
        Disk,
        SplitQueue<'static>,
        Option<((&'a Mmio, u64), u8)>,
    ),
    Refused,
> {
    add_status(common, status::ACKNOWLEDGE)?;
    add_status(common, status::DRIVER)?;
    let features = negotiate(offered_features(common)?).ok_or(Refused("not modern"))?;
    accept_features(common, features)?;
    add_status(common, status::FEATURES_OK)?;
    if device_status(common)? & status::FEATURES_OK == 0 {
        return Err(Refused("it refuses the features"));
    }
    // Queue 0: its size, rings and interrupt.
    common.write16(common::QUEUE_SELECT, 0)?;
    let offered = common.read16(common::QUEUE_SIZE)?;
    if offered == 0 {
        return Err(Refused("it has no queue 0"));
    }
    // A power of two no larger than either (the queue rounds down).
    let queue = SplitQueue::new(offered.min(QUEUE_SIZE), page, phys);
    common.write16(common::QUEUE_SIZE, queue.size())?;
    common.write64(common::QUEUE_DESC, queue.desc_phys())?;
    common.write64(common::QUEUE_DRIVER, queue.avail_phys())?;
    common.write64(common::QUEUE_DEVICE, queue.used_phys())?;
    if info.msi.is_some() {
        msix_entry(bars, caps, info)?;
        common.write16(common::QUEUE_MSIX_VECTOR, 0)?;
        if common.read16(common::QUEUE_MSIX_VECTOR)? != 0 {
            return Err(Refused("it takes no MSI-X vector for the queue"));
        }
        // The medium watch's changes share the queue's vector; a device that does not take
        // it has them seen at the next request instead (module docs, step 2).
        common.write16(
            common::CONFIG_MSIX_VECTOR,
            if watch { 0 } else { NO_VECTOR },
        )?;
        if watch && common.read16(common::CONFIG_MSIX_VECTOR)? != 0 {
            common.write16(common::CONFIG_MSIX_VECTOR, NO_VECTOR)?;
        }
    }
    let notify_off = common.read16(common::QUEUE_NOTIFY_OFF)?;
    let notify = caps
        .notify_at(notify_off)
        .and_then(|at| Some((bars.region(&caps.notify, 2)?.0, at)))
        .ok_or(Refused("its notify address lies outside the notify region"))?;
    if !notify.1.is_multiple_of(2) {
        // An odd `notify_off_multiplier` (virtio forbids it): a 16-bit write there fails.
        return Err(Refused("its notify address is odd"));
    }
    let (device, at) = bars
        .region(&caps.device, 8)
        .ok_or(Refused("no device configuration inside its BAR"))?;
    common.write16(common::QUEUE_ENABLE, 1)?;
    add_status(common, status::DRIVER_OK)?;
    let (sectors, generation) = capacity(common, device, at)?;
    let config = watch.then_some(((device, at), generation));
    Ok((notify, Disk::new(sectors, features), queue, config))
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

/// What the server hands requests to: the block rules over the device.
struct Driver<'a> {
    blk: Blk<'a, Handle>,
    dma: &'a Dma,
    replies: Vec<sumi_blk::Reply>,
    release: Vec<Release<Handle>>,
    log: Handle,
    /// An unpin failed (logged once).
    unpin_failed: bool,
    /// A notify write failed (logged once).
    notify_failed: bool,
    /// The `config_generation` the medium watch last acted on (module docs, step 2).
    config_seen: u8,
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
}

impl Handler for Driver<'_> {
    /// `WRITE` is honoured: [`Blk`] refuses writes on a client not opened with it.
    fn open_flags(&self) -> u32 {
        dir::NODE | dir::DIRECTORY | dir::WRITE
    }

    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        self.blk.open(open.from, open.conn, open.path, open.flags)
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        _: &MsgInfo,
        handles: &[Handle],
    ) -> Option<serve::Reply> {
        let dma = self.dma;
        // At most MAX_OBJECT_BYTES: a larger object is the kernel's `Invalid`.
        let pin = |&vmo: &Handle| dma.pin(vmo, MAX_OBJECT_BYTES).map_err(from_error);
        let reply = self
            .blk
            .request(conn, msg, handles.to_vec(), pin, &mut self.release);
        self.release_all();
        reply.map(|bytes| serve::Reply {
            bytes,
            handles: Vec::new(),
        })
    }

    fn closed(&mut self, conn: u64) {
        self.blk.closed(conn, &mut self.release);
        self.release_all();
    }
}

/// The medium watch (module docs, step 2; a no-op without `end-on-change`): once
/// `config_generation` moved, reads `capacity` again (keeping the old size if it never
/// settles), moves the medium generation on and ends every client, closing its connection.
fn watch_medium(server: &mut Server, driver: &mut Driver, device: &Device) {
    let Some(w) = &device.watch else {
        return;
    };
    let Ok(now) = w.common.read8(common::CONFIG_GENERATION) else {
        return;
    };
    if now == driver.config_seen {
        return;
    }
    // A change during the read moves `config_generation` past `now`: seen again next time.
    driver.config_seen = now;
    let old = driver.blk.disk();
    let sectors = capacity(&w.common, w.config.0, w.config.1)
        .ok()
        .map(|(sectors, _)| sectors);
    let disk = Disk {
        sectors: sectors.unwrap_or(old.sectors),
        ..old
    };
    let ended = driver
        .blk
        .medium_changed(disk, clock_get(), &mut driver.release);
    driver.release_all();
    for &conn in &ended {
        server.close(conn, driver);
    }
    let _ = debug_format(
        driver.log,
        format_args!(
            "medium changed: {} sectors{}; {} clients ended",
            disk.sectors,
            if sectors.is_none() {
                " (its size never settled)"
            } else {
                ""
            },
            ended.len()
        ),
    );
}

/// Sends waiting requests to the device (notifying it), then the replies of finished ones,
/// and lets go of what they released. Bounded: replies can only come from `complete` (passed
/// in by the caller first) or, never in practice, from `pump`; a reply that sheds a
/// connection makes no new ones. A medium change is acted on first (module docs, step 2), so
/// no waiting request of an ended client reaches the new medium.
fn settle(server: &mut Server, driver: &mut Driver, device: &Device) {
    watch_medium(server, driver, device);
    for _ in 0..4 {
        if driver.blk.pump(&mut driver.replies, &mut driver.release) {
            let (mmio, at) = device.notify;
            // Queue 0's index. The address was checked at bring-up (inside the region, even),
            // so this cannot fail; were it to, the requests would hang, so say so.
            if let Err(e) = mmio.write16(at, 0)
                && !core::mem::replace(&mut driver.notify_failed, true)
            {
                let _ = debug_format(driver.log, format_args!("notify failed: {e:?}"));
            }
        }
        driver.release_all();
        let replies = core::mem::take(&mut driver.replies);
        if replies.is_empty() {
            return;
        }
        for r in replies {
            let reply = serve::Reply {
                bytes: r.bytes,
                handles: Vec::new(),
            };
            server.send_reply(r.conn, reply, driver);
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let Some(watch) = end_on_change(boot.startup().args.get(1..).unwrap_or(&[])) else {
        let _ = debug_write(log, "unknown arguments: only end-on-change is taken");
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
    let config = match info.bus {
        Bus::Pci {
            vendor: 0x1af4,
            device: 0x1042,
            config,
            ..
        } => config,
        _ => {
            let _ = debug_write(log, "not a virtio block device");
            return 1;
        }
    };
    let mut irqs = handles.irqs.into_iter();
    let (Some(irq), None, Some(dma)) = (irqs.next(), irqs.next(), handles.dma) else {
        let _ = debug_write(log, "not one interrupt and a DMA object");
        return 1;
    };
    let caps = match Caps::parse(|offset| config[usize::from(offset / 4)]) {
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
    // The queue's page and the request headers' page, pinned for the device.
    let Some((pages, phys)) = queue_pages(&dma) else {
        let _ = debug_write(log, "no memory for the queue");
        return 3;
    };
    if phys.iter().all(|&address| address >= 1 << 32) {
        let _ = debug_write(log, "queue and headers above 4 GiB");
    }
    let (queue_page, header_page) = pages;
    let (device, queue) = match bring_up(&bars, &caps, &info, queue_page, phys[0], watch) {
        Ok(d) => d,
        Err(Refused(why)) => {
            let _ = debug_format(log, format_args!("device refused: {why}"));
            return 2;
        }
    };
    let _ = debug_format(
        log,
        format_args!(
            "{} sectors of {SECTOR} bytes{}{}",
            device.disk.sectors,
            if device.disk.read_only {
                ", read-only"
            } else {
                ""
            },
            if device.watch.is_some() {
                "; clients end on a medium change"
            } else {
                ""
            }
        ),
    );
    if let Err(e) = raise_priority() {
        let _ = debug_format(log, format_args!("cannot raise priority: {e:?}"));
    }
    serve_disk(
        log,
        outgoing,
        irq,
        &dma,
        &device,
        queue,
        header_page,
        phys[1],
        lifecycle::take(),
    )
}

/// Two pages for the queue and the request headers: mapped, and pinned to `dma`. Their
/// memory and physical addresses, or `None`.
#[allow(clippy::type_complexity)]
fn queue_pages(
    dma: &Dma,
) -> Option<((&'static mut [u8; PAGE], &'static mut [u8; PAGE]), [u64; 2])> {
    let size = 2 * PAGE as u64;
    let vmo = vmo_create(size).ok()?;
    let mapped = vm::map_anywhere(vmo, size, MAP_WRITE);
    let pinned = mapped.and_then(|_| dma.pin(vmo, size));
    let (Ok(base), Ok(phys)) = (mapped, pinned) else {
        close(&[vmo]);
        return None;
    };
    let [first, second] = phys[..] else {
        close(&[vmo]);
        return None;
    };
    // The object stays mapped and pinned for the driver's life (its handle is never closed).
    // SAFETY: `base` is the start of a fresh, writable, page-aligned 8 KiB mapping that is
    // never unmapped, and nothing else in the program refers to it: the two halves are
    // disjoint pages, each borrowed once, for the rest of the program. The device reaches
    // them by DMA, which `SplitQueue` and `Blk` allow for (volatile accesses).
    let pages = unsafe {
        (
            &mut *(base as *mut [u8; PAGE]),
            &mut *((base + PAGE as u64) as *mut [u8; PAGE]),
        )
    };
    Some((pages, [first, second]))
}

/// Serves the disk until the port fails (see the module docs).
#[allow(clippy::too_many_arguments)]
fn serve_disk(
    log: Handle,
    outgoing: Handle,
    irq: Irq,
    dma: &Dma,
    device: &Device,
    queue: SplitQueue<'static>,
    header_page: &'static mut [u8; PAGE],
    header_phys: u64,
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
    let mut driver = Driver {
        blk: Blk::new(device.disk, queue, header_page, header_phys),
        dma,
        replies: Vec::new(),
        release: Vec::new(),
        log,
        unpin_failed: false,
        notify_failed: false,
        config_seen: device.watch.as_ref().map_or(0, |w| w.generation),
    };
    // The medium generation (invariant D17): the clock at bring-up, so a restarted driver
    // never repeats an earlier instance's.
    driver.blk.set_generation(clock_get());
    if let Some(own) = own
        && let Err(e) = lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }
    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port_wait failed: {e:?}"));
                return 4;
            }
        };
        if let (KEY_LIFECYCLE, Some(own)) = (packet.key, own) {
            if lifecycle::read_stop(own).is_some() {
                return finish(port, &irq, &mut server, &mut driver, device);
            }
            // Not a `STOP`: dropped; watch for the next message.
            let _ = lifecycle::watch(own, port, KEY_LIFECYCLE);
        } else if packet.key == KEY_IRQ {
            // Acknowledge, service, re-arm (spec §6.3).
            if let Some((mmio, offset)) = device.isr {
                let _ = mmio.read8(offset);
            }
            let _ = irq.ack();
            driver
                .blk
                .complete(&mut driver.replies, &mut driver.release);
            settle(&mut server, &mut driver, device);
            if let Err(e) = irq.arm(port, KEY_IRQ) {
                let _ = debug_format(log, format_args!("cannot re-arm: {e:?}"));
                return 4;
            }
        } else if server.owns(packet.key) {
            // A medium change is acted on before the message is served (step 2).
            watch_medium(&mut server, &mut driver, device);
            server.dispatch(&packet, &mut driver);
            settle(&mut server, &mut driver, device);
        }
    }
}

/// After a `STOP`: takes no new request, and runs the ones it holds to their end (waiting
/// ones go to the device as the queue frees; each is completed and answered). Only the
/// interrupt is read. Returns the exit code (0), or 4 if the port fails.
fn finish(
    port: Handle,
    irq: &Irq,
    server: &mut Server,
    driver: &mut Driver,
    device: &Device,
) -> i64 {
    loop {
        settle(server, driver, device);
        if driver.blk.pending() == (0, 0) {
            return 0;
        }
        match port_wait(port, WAIT_FOREVER) {
            Ok(p) if p.key == KEY_IRQ => {
                if let Some((mmio, offset)) = device.isr {
                    let _ = mmio.read8(offset);
                }
                let _ = irq.ack();
                driver
                    .blk
                    .complete(&mut driver.replies, &mut driver.release);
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
