//! The device manager (`devd`, spec §13.1): a child of `init` that holds the hardware
//! authority, builds each driver exactly its device's objects, and supervises the drivers like
//! services, but never escalates: giving up on one driver leaves the others running.
//!
//! Bootstrap: `debug_log`; `ns` (its view: `/boot`); `ns_bind` (its bind scope, `/dev`);
//! `job` (its own; drivers' jobs go below it); `hardware_authority`; `outgoing` (published at
//! `/svc/devices`, and its node `admin` at `/admin/devices`); `lifecycle` (its end of its
//! lifecycle channel, shutdown spec §6.2).
//!
//! On a `STOP` on its `lifecycle` (shutdown spec §6.5) it stops its drivers in reverse
//! `drivers.conf` order the same way (`Children::stop_all_with`, passing the `STOP`'s reason
//! on; each driver's `stop_wait` from `drivers.conf`), and exits with 0.
//!
//! 1. Reads `/boot/etc/drivers.conf` (`sumi_config::parse`, `check_drivers`). On an error it
//!    logs `drivers.conf:N: reason`, starts no driver, and still serves `/svc/devices` and
//!    `/admin/devices`.
//! 2. Enumerates PCI and logs every function it finds ([`pci`]). `pci:VVVV:DDDD` matches the
//!    first function with that vendor and device id; only modern virtio functions (vendor
//!    0x1af4, devices 0x1040–0x107f) are driven (any other is logged and not started).
//!    `isa:i8042` matches the PS/2 controller and `isa:rtc` the CMOS clock, assumed at their
//!    fixed ports (the driver's own self-test decides whether it is there).
//! 3. Supervises the matched drivers (`sumi_rt::supervise`, not escalating). Before each
//!    start it builds the device's objects, retrying `Busy` from any create call (the
//!    previous instance's objects may still be closing; carried item 1) every 50 ms, doubling,
//!    for up to 2 s:
//!    - `isa:i8042`: I/O ports 0x60 and 0x64, one object each, and ISA interrupts 1 and 12.
//!    - `isa:rtc`: I/O ports 0x70 and 0x71, one object over both, and no interrupt.
//!    - A virtio function ([`virtio_objects`]): its DMA object first (kept; the driver gets a
//!      `WRITE | TRANSFER` duplicate), its configuration space, its BARs sized with decoding
//!      off, an MMIO object per memory BAR, one MSI interrupt, MSI-X on, the device reset
//!      (spec §13.1: `device_status` 0, read back until 0 within 100 ms), and only then
//!      memory decoding, bus mastering and INTx-disable in its command register.
//!
//!    The driver gets no namespace (no `ns`: it runs inside `devd`'s app, see
//!    `supervise::Ctx::new_apps`), `outgoing`, and `device`: a channel holding one
//!    `DeviceInfo` message with the objects. Its `publish` pairs are bound before it runs
//!    (`Open(node, NODE)` on its outgoing channel, then `ns::bind`), and the line `devd
//!    i8042 → /dev/kbd0 /dev/mouse0` logged once it runs. When an instance ends, the DMA
//!    object `devd` kept for it is closed before anything else (the kernel turns bus
//!    mastering off, then releases the pins; Review Focus 3), then its job is cleaned up; its
//!    policy restarts it with fresh objects (and a freshly reset device).
//! 4. Serves its protocol on `outgoing` (`serve::Server`; hardening spec §5). What a connection
//!    may do is decided by how it was opened ([`Access`]), never by who holds it: `devd`
//!    reads no uid or gid, and holding the connection is the permission.
//!    - **List** (`Open("")` on `outgoing`: `/svc/devices`, which any view may keep): `List`
//!      answers each driver's name, device, state, restart count and pid. `Restart` and
//!      `Grant` are `ACCESS_DENIED`.
//!    - **The control node** (`Open("admin", NODE)` on `outgoing`, which only its supervisor
//!      can send: `nsd` forwards no `NODE` open, and a service admits one only on `outgoing`),
//!      which `init` binds at `/admin/devices` before `devd` runs. An `Open("")` on it
//!      (what `nsd` forwards for `/admin/devices`) makes a control connection; any other open
//!      or request on it is `NOT_FOUND`. Any other open on `outgoing` (`/svc/devices/admin`
//!      included) is `NOT_FOUND`.
//!    - **Control** (`/admin/devices`, which no view of the normal configuration keeps):
//!      `List`; `Restart { name }` kills the driver's job (its policy brings it back); and
//!      `Grant { name, action, app }` (only `ACTION_RESTART`, else `UNSUPPORTED`; an unknown
//!      driver `NOT_FOUND`) makes a channel, serves its server end as a grant
//!      (`Server::adopt`, counted like an open for `app`, the app that will hold it, which the
//!      control connection's holder names: ruling K4; so `NoMemory` at that app's cap, with
//!      both ends closed) and replies `OK` with the client end.
//!    - **A grant**: one `Restart` of its driver. Any other request, a `Restart` naming another
//!      driver, and any `Restart` once one has succeeded are `ACCESS_DENIED`; a malformed
//!      `Restart` gets its decode status, and a restart that found no running instance
//!      `UNAVAILABLE`, and neither spends the grant. A grant is a capability of its own:
//!      closing the control connection it came from does not end it.
//!
//!    Control connections are opened by `nsd` on the node connection, with the opener's
//!    `on_behalf_of`, which the serving helper trusts there (only `nsd` holds that connection's
//!    client end; plan 7d Task 1): each counts for its opener's app. Restarting drivers needs
//!    `/admin/devices` or a grant: nothing in the normal configuration has either, so there
//!    drivers are restarted only by their policy (or a reboot) until the privilege service,
//!    its policy file and its prompt arrive with accounts (hardening spec §5.4).
//!
//! Exit codes (it returns only if it cannot go on): 1 a bootstrap handle is missing; 2 no
//! port, timer or server; 3 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

mod pci;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::MSG_MAX_BYTES;
use sumi_config::{Match, Node};
use sumi_proto::device::{BARS, Bar, BarKind, Bus, DEVICE_INFO_MAX, DeviceInfo, IsaName, Msix};
use sumi_proto::devices::{
    self, ACTION_RESTART, DriverEntry, GAVE_UP, GRANT, Grant, LIST, ListReply, RESTART, RESTARTING,
    RUNNING, Restart,
};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::{NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, dir, from_error, kind};
use sumi_rt::driver::{Mmio, VirtioCommon};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::{Children, Ctx, Hooks, REQUEST_NS, StartError, StatusName, sleep};
use sumi_rt::{
    Error, Handle, IRQ_ISA, MsgInfo, WAIT_FOREVER, bootstrap, channel_create, channel_write,
    clock_get, deadline_after, debug_format, debug_write, dma_create, exit, file, handle_close,
    handle_duplicate, ioport_create, irq_create, lifecycle, mmio_create, ns, port_create,
    port_wait, rights,
};
use sumi_supervise::{BusyRetry, ChildState};
use sumi_virtio::pci::Caps;

/// Where the driver configuration is, in its view.
const CONFIG: &str = "/boot/etc/drivers.conf";
/// The largest configuration it reads.
const CONFIG_MAX: usize = 64 << 10;
/// Its drivers' port keys start here (the restart timer's is this one); the server's (for
/// `/svc/devices`, `/admin/devices` and grants) from `serve::KEY_BASE` up.
const CHILDREN_KEY: u64 = 1;
/// Its own lifecycle channel's key: above its drivers', below the server's.
const LIFECYCLE_KEY: u64 = 1 << 61;
/// The control node's name on `outgoing` (`publish = … admin:/admin/devices`).
const ADMIN_NODE: &str = "admin";
/// The PS/2 controller's data and command/status ports, and its keyboard and mouse lines.
const I8042_DATA: u16 = 0x60;
const I8042_COMMAND: u16 = 0x64;
const I8042_KEYBOARD_IRQ: u64 = 1;
const I8042_MOUSE_IRQ: u64 = 12;
/// The CMOS clock's index and data ports (`isa:rtc`): one object over both, no interrupt.
#[cfg(target_arch = "x86_64")]
const RTC_PORTS: u16 = 0x70;
#[cfg(target_arch = "x86_64")]
const RTC_PORT_COUNT: u16 = 2;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// virtio's PCI vendor id, and its modern (virtio 1.x) device ids.
const VIRTIO_VENDOR: u16 = 0x1af4;
const VIRTIO_MODERN: core::ops::RangeInclusive<u16> = 0x1040..=0x107f;
/// How long a virtio device may take to reset.
const RESET_NS: u64 = 100_000_000;
/// A page.
const PAGE: u64 = 4096;

/// A device a driver drives.
#[derive(Clone, Copy, Debug)]
enum Device {
    /// The PS/2 controller (`isa:i8042`).
    I8042,
    /// The CMOS real-time clock (`isa:rtc`).
    Rtc,
    /// A modern virtio PCI function.
    Virtio(pci::Function),
}

impl Device {
    /// How `List` shows it: `isa i8042`, `pci 00:03.0 1af4:1042`.
    fn describe(&self) -> String {
        match self {
            Device::I8042 => String::from("isa i8042"),
            Device::Rtc => String::from("isa rtc"),
            Device::Virtio(f) => {
                format!("pci {} {:04x}:{:04x}", pci::Bdf(f.bdf), f.vendor, f.device)
            }
        }
    }
}

/// `f()`, tried again while it says `Busy` ([`BusyRetry`]: 50 ms, doubling, for up to 2 s);
/// logs the retries under `what`.
fn retry_busy<T>(
    ctx: &Ctx,
    what: &str,
    mut f: impl FnMut() -> Result<T, Error>,
) -> Result<T, Error> {
    let mut retry = BusyRetry::new(clock_get());
    let mut retries = 0u32;
    loop {
        match f() {
            Err(Error::Busy) => match retry.next(clock_get()) {
                Some(wait) => {
                    if retries == 0 {
                        ctx.log(format_args!("{what} busy; retrying"));
                    }
                    retries += 1;
                    sleep(wait);
                }
                None => {
                    ctx.log(format_args!("{what} still busy after 2 s"));
                    return Err(Error::Busy);
                }
            },
            result => {
                if retries > 0 && result.is_ok() {
                    ctx.log(format_args!("{what} free after {retries} retries"));
                }
                return result;
            }
        }
    }
}

/// The PS/2 controller's objects, in `DeviceInfo` order: the keyboard's and the mouse's
/// interrupts, then the data and the command/status ports.
fn i8042_objects(ctx: &Ctx, hw: Handle) -> Result<(DeviceInfo, Vec<Handle>), Error> {
    let info = DeviceInfo {
        bus: Bus::Isa {
            name: IsaName::new("i8042").ok_or(Error::Invalid)?,
        },
        bars: [Bar::default(); BARS],
        msix: None,
        msi: None,
        n_mmio: 0,
        n_irq: 2,
        has_dma: false,
        n_io: 2,
    };
    let mut made = Vec::new();
    let result = (|| {
        for line in [I8042_KEYBOARD_IRQ, I8042_MOUSE_IRQ] {
            let what = format!("ISA interrupt {line}");
            let (irq, _) = retry_busy(ctx, &what, || irq_create(hw, IRQ_ISA, line))?;
            made.push(irq);
        }
        for port in [I8042_DATA, I8042_COMMAND] {
            let what = format!("I/O port {port:#x}");
            made.push(retry_busy(ctx, &what, || ioport_create(hw, port, 1))?);
        }
        Ok(())
    })();
    if let Err(e) = result {
        close(&made);
        return Err(e);
    }
    Ok((info, made))
}

/// The CMOS clock's objects: one I/O port object over ports 0x70 and 0x71 (the index and the
/// data port), and no interrupt. Nothing else of the CMOS is reachable: no other port.
#[cfg(target_arch = "x86_64")]
fn rtc_objects(ctx: &Ctx, hw: Handle) -> Result<(DeviceInfo, Vec<Handle>), Error> {
    let info = DeviceInfo {
        bus: Bus::Isa {
            name: IsaName::new("rtc").ok_or(Error::Invalid)?,
        },
        bars: [Bar::default(); BARS],
        msix: None,
        msi: None,
        n_mmio: 0,
        n_irq: 0,
        has_dma: false,
        n_io: 1,
    };
    let ports = retry_busy(ctx, "I/O ports 0x70-0x71", || {
        ioport_create(hw, RTC_PORTS, RTC_PORT_COUNT)
    })?;
    Ok((info, vec![ports]))
}

/// Resets the virtio device whose BARs are `bars` and whose structures `caps` describes
/// (spec §13.1; the one reset, `sumi_virtio::reset`), through a short-lived mapping of the
/// MMIO object `objects` holds for the BAR of its common configuration (the object the driver
/// gets: a second one over the same range would be `Busy`). `Invalid` if that structure does
/// not lie inside a memory BAR; `TimedOut` if the device is not reset within 100 ms.
fn virtio_reset(
    bars: &[pci::Bar; BARS],
    objects: &[Option<Handle>; BARS],
    caps: &Caps,
) -> Result<(), Error> {
    let region = caps.common;
    let i = usize::from(region.bar);
    let (Some(bar), Some(Some(object))) = (bars.get(i), objects.get(i)) else {
        return Err(Error::Invalid);
    };
    // The region is the device's word: it must fit its BAR and hold the whole structure.
    if !region.fits(bar.size) || region.length < sumi_virtio::common::LEN {
        return Err(Error::Invalid);
    }
    let size = bar
        .size
        .checked_next_multiple_of(PAGE)
        .ok_or(Error::Invalid)?;
    Mmio::with_mapped(*object, size, |mmio| {
        let common = VirtioCommon::new(mmio, u64::from(region.offset)).ok_or(Error::Invalid)?;
        sumi_virtio::reset(&common, clock_get, deadline_after(RESET_NS))
            .map_err(|_| Error::TimedOut)
    })?
}

/// A virtio function's objects (spec §13.1), in `DeviceInfo` order: an MMIO object per memory
/// BAR, the MSI interrupt, a `WRITE | TRANSFER` duplicate of the DMA object; and the DMA
/// object `devd` keeps. The steps:
/// 1. The DMA object, first: once it exists, the previous instance's is gone (its quarantine
///    done), so nothing else writes the command register while the steps below do.
/// 2. The configuration space (for the driver: `Bus::Pci`'s `config`), and its virtio and
///    MSI-X capabilities ([`Caps::parse`]).
/// 3. The BARs, sized with decoding off ([`pci::size_bars`]); an MMIO object per memory BAR
///    (page-aligned; its size rounded up to a page).
/// 4. One MSI interrupt; MSI-X on, its function mask off.
/// 5. Memory decoding on (bus mastering still off), the device reset through the MMIO object
///    of step 3 ([`virtio_reset`]: it forgets any queue a previous driver set up), and only
///    then bus mastering and INTx-disable on.
fn virtio_objects(
    ctx: &Ctx,
    hw: Handle,
    f: &pci::Function,
) -> Result<(DeviceInfo, Vec<Handle>, Handle), Error> {
    let what = format!("DMA object of {}", pci::Bdf(f.bdf));
    let dma = retry_busy(ctx, &what, || dma_create(hw, f.bdf))?;
    let mut made = Vec::new();
    let result = (|| {
        let config = pci::config(hw, f.bdf)?;
        let caps = Caps::parse(|offset| config[usize::from(offset / 4)]).map_err(|e| {
            ctx.log(format_args!("{}: capabilities: {e:?}", pci::Bdf(f.bdf)));
            Error::Invalid
        })?;
        let bars = pci::size_bars(hw, f.bdf)?;
        let mut described = [Bar::default(); BARS];
        let mut objects = [None; BARS];
        for ((bar, d), object) in bars.iter().zip(&mut described).zip(&mut objects) {
            *d = Bar {
                kind: bar.kind,
                size: bar.size,
            };
            if !matches!(bar.kind, BarKind::Mem32 | BarKind::Mem64) {
                continue;
            }
            let size = bar
                .size
                .checked_next_multiple_of(PAGE)
                .ok_or(Error::Invalid)?;
            if !bar.base.is_multiple_of(PAGE) {
                ctx.log(format_args!(
                    "{}: a BAR at {:#x}",
                    pci::Bdf(f.bdf),
                    bar.base
                ));
                return Err(Error::Invalid);
            }
            let what = format!("MMIO at {:#x}", bar.base);
            let mmio = retry_busy(ctx, &what, || mmio_create(hw, bar.base, size))?;
            made.push(mmio);
            *object = Some(mmio);
        }
        let n_mmio = made.len();
        #[cfg(target_arch = "x86_64")]
        let (irq, msi) = retry_busy(ctx, "MSI interrupt", || irq_create(hw, sumi_rt::IRQ_MSI, 0))?;
        #[cfg(target_arch = "aarch64")]
        let (irq, msi) = match retry_busy(ctx, "PCI MSI-X", || {
            irq_create(hw, sumi_rt::IRQ_PCI_MSI, f.bdf.into())
        }) {
            Ok(pair) => pair,
            Err(Error::AccessDenied) => {
                // Root bus INTx pins rotate by PCI slot on virt. INTID 35
                // corresponds to SPI 3, the first of four level interrupts.
                let pin = (config[0x3c / 4] >> 8) & 255;
                if f.bdf >= 256 || !(1..=4).contains(&pin) {
                    return Err(Error::Invalid);
                }
                let id = 35 + ((u32::from(f.bdf >> 3) + pin - 1) & 3);
                retry_busy(ctx, "PCI interrupt", || irq_create(hw, IRQ_ISA, id.into()))?
            }
            Err(e) => return Err(e),
        };
        made.push(irq);
        if msi.is_some() {
            pci::msix_enable(hw, f.bdf, caps.msix.cap)?;
        } else {
            #[cfg(target_arch = "aarch64")]
            pci::intx_enable(hw, f.bdf, caps.msix.cap)?;
        }
        pci::command_set(hw, f.bdf, pci::COMMAND_MEMORY)?;
        virtio_reset(&bars, &objects, &caps).inspect_err(|e| {
            ctx.log(format_args!("{}: reset: {e:?}", pci::Bdf(f.bdf)));
        })?;
        pci::command_set(
            hw,
            f.bdf,
            pci::COMMAND_MEMORY
                | pci::COMMAND_BUS_MASTER
                | if msi.is_some() {
                    pci::COMMAND_INTX_DISABLE
                } else {
                    0
                },
        )?;
        made.push(handle_duplicate(dma, rights::WRITE | rights::TRANSFER)?);
        Ok(DeviceInfo {
            bus: Bus::Pci {
                bdf: f.bdf,
                vendor: f.vendor,
                device: f.device,
                class: f.class,
                config,
            },
            bars: described,
            msix: Some(Msix {
                bar: caps.msix.table_bar,
                offset: caps.msix.table_offset,
                entries: caps.msix.entries,
            }),
            msi,
            // At most 6 MMIO objects, one interrupt.
            n_mmio: n_mmio as u8,
            n_irq: 1,
            has_dma: true,
            n_io: 0,
        })
    })();
    match result {
        Ok(info) => Ok((info, made, dma)),
        Err(e) => {
            close(&made);
            close(&[dma]);
            Err(e)
        }
    }
}

/// The `device` channel a driver starts with: one queued `DeviceInfo` message carrying
/// `handles` (given away whatever happens). Returns the driver's end.
fn device_channel(info: &DeviceInfo, handles: &[Handle]) -> Result<Handle, Error> {
    let mut buf = [0u8; DEVICE_INFO_MAX];
    let made = info
        .encode(&mut buf)
        .map_err(|_| Error::Invalid)
        .and_then(|n| channel_create().map(|ends| (n, ends)));
    let (n, (ours, theirs)) = match made {
        Ok(m) => m,
        Err(e) => {
            close(handles);
            return Err(e);
        }
    };
    let written = channel_write(ours, &buf[..n], handles);
    // The message stays queued for the driver's end.
    close(&[ours]);
    match written {
        Ok(()) => Ok(theirs),
        Err(e) => {
            close(handles);
            close(&[theirs]);
            Err(e)
        }
    }
}

/// The drivers' devices and what `devd` keeps of each running instance's objects (the
/// supervision hooks).
struct Drivers {
    hw: Handle,
    /// Per driver (as `Children` numbers them).
    devices: Vec<Device>,
    /// The objects kept per driver while an instance runs, closed when it ends: a virtio
    /// function's DMA object; none for the PS/2 controller, whose objects all go to the
    /// driver.
    kept: Vec<Vec<Handle>>,
}

impl Hooks for Drivers {
    fn before_start(
        &mut self,
        ctx: &Ctx,
        i: usize,
        _node: &Node,
    ) -> Result<Vec<(&'static str, Handle)>, StartError> {
        let failed = |e| StartError {
            step: "device",
            status: from_error(e),
            unbound: None,
        };
        let (info, handles, kept) = match self.devices.get(i) {
            Some(Device::I8042) => {
                let (info, handles) = i8042_objects(ctx, self.hw).map_err(failed)?;
                (info, handles, None)
            }
            Some(Device::Rtc) => {
                #[cfg(target_arch = "aarch64")]
                {
                    match retry_busy(ctx, "PL031", || mmio_create(self.hw, 0x0901_0000, 4096)) {
                        Ok(page) => return Ok(vec![("pl031", page)]),
                        Err(Error::AccessDenied) => {} // Firmware owns this RTC.
                        Err(error) => return Err(failed(error)),
                    }
                    let time = ctx.boot_time.ok_or_else(|| failed(Error::Invalid))?;
                    let copy =
                        handle_duplicate(time, rights::READ | rights::TRANSFER).map_err(failed)?;
                    return Ok(vec![("boot_time", copy)]);
                }
                #[cfg(target_arch = "x86_64")]
                let (info, handles) = rtc_objects(ctx, self.hw).map_err(failed)?;
                #[cfg(target_arch = "x86_64")]
                (info, handles, None)
            }
            Some(Device::Virtio(f)) => {
                let (info, handles, dma) = virtio_objects(ctx, self.hw, f).map_err(failed)?;
                (info, handles, Some(dma))
            }
            None => return Err(failed(Error::Invalid)),
        };
        let device = match device_channel(&info, &handles) {
            Ok(d) => d,
            Err(e) => {
                close(kept.as_slice());
                return Err(failed(e));
            }
        };
        if let Some(slot) = self.kept.get_mut(i) {
            slot.extend(kept);
        } else {
            close(kept.as_slice());
        }
        Ok(vec![("device", device)])
    }

    fn started(&mut self, ctx: &Ctx, _i: usize, node: &Node) {
        let paths: Vec<&str> = node.publish.iter().map(|(_, p)| p.as_str()).collect();
        ctx.log(format_args!("{} → {}", node.name, paths.join(" ")));
    }

    /// Before the instance's job is cleaned up: the DMA object goes first (the driver's own
    /// duplicate died with it), so the kernel turns bus mastering off and releases the pins
    /// (charged to the driver's job) now; then whatever else was kept.
    fn ended(&mut self, _ctx: &Ctx, i: usize, _node: &Node) {
        if let Some(kept) = self.kept.get_mut(i) {
            // The DMA object is the only one kept, and so the first.
            close(kept);
            kept.clear();
        }
    }
}

/// What a connection may do, by how it was opened (see the module docs, item 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    /// `/svc/devices`: `List` only.
    List,
    /// The control node its supervisor bound at `/admin/devices`: opens of `""` only.
    AdminNode,
    /// `/admin/devices`: `List`, `Restart` and `Grant`.
    Admin,
    /// One `Restart` of the driver `driver` (as `Children` numbers them), until `spent`.
    Granted { driver: usize, spent: bool },
}

/// A grant [`Control::request`] made: the main loop serves its `server` end
/// ([`Server::adopt`], which the handler cannot reach) and answers the request `header` on
/// `conn` with `client`, or with the error, both ends closed.
struct PendingGrant {
    conn: u64,
    header: Header,
    driver: usize,
    /// The app the grant counts for: the one the `Grant` names (ruling K4).
    app: u64,
    server: Handle,
    client: Handle,
}

/// The connections' state, kept across packets.
#[derive(Default)]
struct Connections {
    access: BTreeMap<u64, Access>,
    pending: Vec<PendingGrant>,
}

/// The protocol's handler (see the module docs, item 4).
struct Control<'a> {
    children: &'a mut Children,
    drivers: &'a Drivers,
    conns: &'a mut Connections,
}

impl Control<'_> {
    fn list(&self, header: &Header) -> Reply {
        let described: Vec<String> = self.drivers.devices.iter().map(Device::describe).collect();
        // `devices` is numbered as the children are.
        let entries = (described.iter().enumerate())
            .filter_map(|(i, device)| Some((i, device, self.children.node(i)?)))
            .map(|(i, device, node)| DriverEntry {
                name: &node.name,
                device,
                state: match self.children.state(i) {
                    ChildState::Running => RUNNING,
                    ChildState::Waiting { .. } => RESTARTING,
                    // Not running and not coming back: given up on, or (`restart = never`
                    // or `on-crash` after a clean exit) stopped by its policy.
                    ChildState::GaveUp | ChildState::Stopped => GAVE_UP,
                },
                restarts: self.children.restarts(i),
                pid: self.children.pid(i).unwrap_or(0),
            })
            .collect();
        let mut bytes = vec![0u8; MSG_MAX_BYTES];
        let reply = ListReply { entries };
        match reply.encode(&mut bytes) {
            Ok(n) => {
                bytes.truncate(n);
                let _ = set_txid(&mut bytes, header.txid);
                Reply {
                    bytes,
                    handles: Vec::new(),
                }
            }
            Err(status) => Reply::status(header, status),
        }
    }

    /// The driver `name`'s number.
    fn driver(&self, name: &str) -> Option<usize> {
        (0..self.children.len()).find(|&i| self.children.node(i).is_some_and(|n| n.name == name))
    }

    /// Kills the driver `i`'s running instance; `UNAVAILABLE` if none runs.
    fn restart(&mut self, i: usize) -> Status {
        if self.children.kill(i) {
            OK
        } else {
            UNAVAILABLE
        }
    }

    /// `Grant` on the control connection `conn`: checks it and makes the grant's channel, which
    /// the main loop serves for the app the `Grant` names and answers with ([`PendingGrant`]);
    /// `Err` with the status to answer at once.
    fn grant(&mut self, conn: u64, header: &Header, msg: &[u8]) -> Result<(), Status> {
        let grant = Grant::decode(msg)?;
        if grant.action != ACTION_RESTART {
            return Err(UNSUPPORTED);
        }
        let driver = self.driver(grant.name).ok_or(NOT_FOUND)?;
        let (server, client) = channel_create().map_err(from_error)?;
        self.conns.pending.push(PendingGrant {
            conn,
            header: *header,
            driver,
            app: grant.app,
            server,
            client,
        });
        Ok(())
    }

    /// A request on the grant `conn` for the driver `driver`: one `Restart` of it, unless
    /// `spent`.
    fn granted(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        driver: usize,
        spent: bool,
    ) -> Status {
        if header.ordinal != RESTART || spent {
            return from_error(Error::AccessDenied);
        }
        let named = |r: Restart<'_>| self.children.node(driver).is_some_and(|n| n.name == r.name);
        match Restart::decode(msg) {
            Ok(r) if named(r) => {
                let status = self.restart(driver);
                // A restart that found nothing to kill did nothing: the grant stays.
                if status == OK {
                    self.conns.access.insert(
                        conn,
                        Access::Granted {
                            driver,
                            spent: true,
                        },
                    );
                }
                status
            }
            Ok(_) => from_error(Error::AccessDenied),
            Err(status) => status,
        }
    }

    /// A request on a control connection.
    fn admin(&mut self, conn: u64, header: &Header, msg: &[u8]) -> Option<Reply> {
        let status = match header.ordinal {
            LIST => match devices::List::decode(msg) {
                Ok(_) => return Some(self.list(header)),
                Err(status) => status,
            },
            RESTART => match Restart::decode(msg) {
                Ok(r) => match self.driver(r.name) {
                    Some(i) => self.restart(i),
                    None => NOT_FOUND,
                },
                Err(status) => status,
            },
            // Answered by the main loop once the grant is served.
            GRANT => match self.grant(conn, header, msg) {
                Ok(()) => return None,
                Err(status) => status,
            },
            _ => UNSUPPORTED,
        };
        Some(Reply::status(header, status))
    }
}

impl Handler for Control<'_> {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let node = open.flags & dir::NODE != 0;
        let access = match (open.from, open.path, node) {
            (None, "", false) => Access::List,
            // Only its supervisor sends a `NODE` open on `outgoing`, and on its own behalf.
            (None, ADMIN_NODE, true) if open.on_behalf_of.is_none() => Access::AdminNode,
            (None, _, _) => return Err(NOT_FOUND),
            // `NODE` never gets here (`Admission` refuses it on an accepted connection).
            (Some(from), path, _) => match self.conns.access.get(&from) {
                Some(Access::AdminNode) if path.is_empty() => Access::Admin,
                Some(Access::AdminNode) => return Err(NOT_FOUND),
                _ => return Err(UNSUPPORTED),
            },
        };
        self.conns.access.insert(open.conn, access);
        Ok(kind::SERVICE)
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        close(handles);
        let header = Header::decode(msg).ok()?;
        let denied = from_error(Error::AccessDenied);
        let status = match self.conns.access.get(&conn).copied() {
            Some(Access::List) => match header.ordinal {
                LIST => match devices::List::decode(msg) {
                    Ok(_) => return Some(self.list(&header)),
                    Err(status) => status,
                },
                RESTART | GRANT => denied,
                _ => UNSUPPORTED,
            },
            Some(Access::Admin) => return self.admin(conn, &header, msg),
            Some(Access::Granted { driver, spent }) => {
                self.granted(conn, &header, msg, driver, spent)
            }
            Some(Access::AdminNode) | None => NOT_FOUND,
        };
        Some(Reply::status(&header, status))
    }

    fn closed(&mut self, conn: u64) {
        self.conns.access.remove(&conn);
    }
}

/// Serves and answers the grants the last request made (see [`PendingGrant`]): a grant whose
/// server end cannot be served (its requester's app is at its cap: `NoMemory`) is answered
/// with that error, both ends closed, and counts for nothing.
fn serve_grants(server: &mut Server, control: &mut Control<'_>) {
    for grant in core::mem::take(&mut control.conns.pending) {
        let reply = match server.adopt(grant.server, grant.app) {
            Ok(key) => {
                let access = Access::Granted {
                    driver: grant.driver,
                    spent: false,
                };
                control.conns.access.insert(key, access);
                Reply {
                    handles: vec![grant.client],
                    ..Reply::status(&grant.header, OK)
                }
            }
            Err(e) => {
                close(&[grant.server, grant.client]);
                Reply::status(&grant.header, from_error(e))
            }
        };
        // A requester that is gone takes the client end with it (closed), and the grant ends
        // when its server end reads `PEER_CLOSED`.
        server.send_reply(grant.conn, reply, control);
    }
}

/// The driver nodes in `drivers.conf`, or the reason there are none.
fn config(view: Handle) -> Result<Vec<Node>, String> {
    let (conn, _) = ns::open(view, CONFIG, 0, deadline_after(REQUEST_NS))
        .map_err(|s| format!("{CONFIG}: {}", StatusName(s)))?;
    let text = file::read_all(conn, CONFIG_MAX, deadline_after(REQUEST_NS));
    close(&[conn]);
    let text = text.map_err(|s| format!("{CONFIG}: {}", StatusName(s)))?;
    let text = core::str::from_utf8(&text).map_err(|_| format!("{CONFIG}: not UTF-8"))?;
    let config = sumi_config::parse(text)
        .and_then(|c| c.check_drivers().map(|()| c))
        .map_err(|e| format!("drivers.conf:{e}"))?;
    Ok(config.nodes)
}

/// The drivers whose device is here, with their devices; logs the others.
fn matched(log: Handle, nodes: Vec<Node>, found: &[pci::Function]) -> (Vec<Node>, Vec<Device>) {
    let mut drivers = Vec::new();
    let mut devices = Vec::new();
    for node in nodes {
        let device = match &node.matches {
            Some(Match::Isa(name)) if name == "i8042" => Some(Device::I8042),
            Some(Match::Isa(name)) if name == "rtc" => Some(Device::Rtc),
            Some(Match::Isa(name)) => {
                let _ = debug_format(log, format_args!("{}: no ISA device {name}", node.name));
                None
            }
            Some(selector @ (Match::Pci { vendor, device } | Match::PciAt { vendor, device, .. })) => {
                let here = found.iter().find(|f| {
                    // On virt the firmware ESP is a second virtio disk.
                    // Even an unqualified selector must never publish it.
                    if cfg!(target_arch="aarch64") && f.bdf == 0x18 { return false; }
                    selector.accepts_pci(f.vendor, f.device, f.bdf)
                        && !devices
                            .iter()
                            .any(|d| matches!(d,Device::Virtio(taken) if taken.bdf==f.bdf))
                });
                let why = match here {
                    Some(f) if f.vendor == VIRTIO_VENDOR && VIRTIO_MODERN.contains(&f.device) => {
                        None
                    }
                    Some(_) => Some("found; only modern virtio devices are driven"),
                    None => Some("not found"),
                };
                if let Some(why) = why {
                    let _ = debug_format(
                        log,
                        format_args!("{}: pci {vendor:04x}:{device:04x} {why}", node.name),
                    );
                }
                here.filter(|_| why.is_none()).map(|f| Device::Virtio(*f))
            }
            None => None,
        };
        if let Some(d) = device {
            drivers.push(node);
            devices.push(d);
        }
    }
    (drivers, devices)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let (Some(view), Some(scope), Some(job), Some(hw), Some(outgoing)) = (
        boot.take("ns"),
        boot.take("ns_bind"),
        boot.take("job"),
        boot.take("hardware_authority"),
        boot.take("outgoing"),
    ) else {
        let _ = debug_write(
            log,
            "missing ns, ns_bind, job, hardware_authority or outgoing",
        );
        return 1;
    };
    let own = lifecycle::take();
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return 2;
    };
    // Opens of /svc/devices and the control node wait in `outgoing` until the loop below runs.
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "cannot serve /svc/devices and /admin/devices");
        return 2;
    };
    server.set_log(log);

    let nodes = config(view).unwrap_or_else(|why| {
        let _ = debug_format(log, format_args!("{why}; no driver started"));
        Vec::new()
    });
    let found = pci::enumerate(hw);
    for f in &found {
        let _ = debug_format(log, format_args!("{f}"));
    }
    let (nodes, devices) = matched(log, nodes, &found);
    let mut drivers = Drivers {
        hw,
        kept: devices.iter().map(|_| Vec::new()).collect(),
        devices,
    };
    let ctx = Ctx {
        log,
        job,
        // No `APP`: drivers run inside `devd`'s app, with no `ns` (see `Ctx::new_apps`).
        new_apps: false,
        view,
        scope: Some(scope),
        port,
        // Drivers never get it: they get their device's objects.
        #[cfg(target_arch = "aarch64")]
        boot_time: boot.take("boot_time"),
        hardware_authority: None,
        identity_authority: None,
        log_source: None,
        framebuffer: None,
        code_authority: None,
        process_list: None,
        clock_authority: None,
        elf: None,
        private: None,
        // `storage = own` is for `init`'s direct children alone (`sumi-config`).
        storage: core::cell::Cell::new(None),
        net_admin: core::cell::Cell::new(None),
        wait: None,
    };
    let Ok(mut children) = Children::new(nodes, false, CHILDREN_KEY) else {
        let _ = debug_write(log, "no timer");
        return 2;
    };
    // `devd` never escalates.
    let _ = children.start_with(&ctx, &mut drivers);
    let mut conns = Connections::default();
    // Its own `STOP` (a failed watch leaves it to be killed at its deadline).
    if let Some(own) = own
        && let Err(e) = lifecycle::watch(own, port, LIFECYCLE_KEY)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }

    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port_wait failed: {e:?}"));
                return 3;
            }
        };
        if let (LIFECYCLE_KEY, Some(own)) = (packet.key, own) {
            match lifecycle::read_stop(own) {
                Some(reason) => {
                    children.stop_all_with(&ctx, reason, &mut drivers);
                    exit(0);
                }
                // Not a `STOP`: dropped; watch for the next message.
                None => {
                    let _ = lifecycle::watch(own, port, LIFECYCLE_KEY);
                }
            }
        } else if server.owns(packet.key) {
            let mut control = Control {
                children: &mut children,
                drivers: &drivers,
                conns: &mut conns,
            };
            server.dispatch(&packet, &mut control);
            serve_grants(&mut server, &mut control);
        } else if children.owns(packet.key) {
            let _ = children.packet_with(&ctx, &packet, &mut drivers);
        }
    }
}
