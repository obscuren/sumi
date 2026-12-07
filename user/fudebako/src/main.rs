//! The device manager (`fudebako`, spec §13.1): a child of `mizu` that holds the hardware
//! authority, builds each driver exactly its device's objects, and supervises the drivers like
//! services, but never escalates: giving up on one driver leaves the others running.
//!
//! Bootstrap: `debug_log`; `ns` (its view: `/boot`); `ns_bind` (its bind scope, `/dev`);
//! `job` (its own; drivers' jobs go below it); `hardware_authority`; `outgoing` (published at
//! `/svc/devices`).
//!
//! 1. Reads `/boot/etc/drivers.conf` (`sumi_config::parse`, `check_drivers`). On an error it
//!    logs `drivers.conf:N: reason`, starts no driver, and still serves `/svc/devices`.
//! 2. Enumerates PCI and logs every function it finds ([`pci`]); Task 13 matches drivers
//!    against them. `isa:i8042` matches the PS/2 controller, assumed at its fixed ports (the
//!    driver's own self-test decides whether it is there).
//! 3. Supervises the matched drivers (`sumi_rt::supervise`, not escalating). Before each
//!    start it builds the device's objects (for `isa:i8042`: I/O ports 0x60 and 0x64, one
//!    object each, and ISA interrupts 1 and 12), retrying `Busy` from any create call (the
//!    previous instance's objects may still be closing; carried item 1) every 50 ms, doubling,
//!    for up to 2 s. The driver gets an empty namespace, `outgoing`, and `device`: a channel
//!    holding one `DeviceInfo` message with the objects. Its `publish` pairs are bound before
//!    it runs (`Open(node, NODE)` on its outgoing channel, then `ns::bind`), and the line
//!    `fudebako  i8042 → /dev/kbd0 /dev/mouse0` logged once it runs. When an instance ends,
//!    the objects `fudebako` kept for it are closed (Task 13's DMA object); its policy
//!    restarts it with fresh ones.
//! 4. Serves `/svc/devices` on `outgoing` (`serve::Server`): `Open("")` gives a control
//!    connection; `List` answers each driver's name, device, state, restart count and pid;
//!    `Restart { name }` kills the driver's job (its policy brings it back).
//!
//! Exit codes (it returns only if it cannot go on): 1 a bootstrap handle is missing; 2 no
//! port, timer or server; 3 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

mod pci;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::MSG_MAX_BYTES;
use sumi_config::{Match, Node};
use sumi_proto::device::{BARS, Bar, Bus, DeviceInfo, IsaName};
use sumi_proto::devices::{
    self, DriverEntry, GAVE_UP, LIST, ListReply, RESTART, RESTARTING, RUNNING, Restart,
};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::{NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, from_error, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::{Children, Ctx, Hooks, REQUEST_NS, StartError, StatusName, sleep};
use sumi_rt::{
    Error, Handle, IRQ_ISA, MsgInfo, WAIT_FOREVER, bootstrap, channel_create, channel_write,
    clock_get, deadline_after, debug_format, debug_write, file, handle_close, ioport_create,
    irq_create, ns, port_create, port_wait,
};
use sumi_supervise::{BusyRetry, ChildState};

/// Where the driver configuration is, in its view.
const CONFIG: &str = "/boot/etc/drivers.conf";
/// The largest configuration it reads.
const CONFIG_MAX: usize = 64 << 10;
/// Its drivers' port keys start here (the restart timer's is this one); the `/svc/devices`
/// server's from `serve::KEY_BASE` up.
const CHILDREN_KEY: u64 = 1;
/// The PS/2 controller's data and command/status ports, and its keyboard and mouse lines.
const I8042_DATA: u16 = 0x60;
const I8042_COMMAND: u16 = 0x64;
const I8042_KEYBOARD_IRQ: u64 = 1;
const I8042_MOUSE_IRQ: u64 = 12;
/// The largest `DeviceInfo` message (it is about 100 bytes).
const DEVICE_INFO_MAX: usize = 512;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// A device a driver drives.
#[derive(Clone, Copy, Debug)]
enum Device {
    /// The PS/2 controller (`isa:i8042`).
    I8042,
}

impl Device {
    /// How `List` shows it.
    fn describe(&self) -> &'static str {
        match self {
            Device::I8042 => "isa i8042",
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

/// The drivers' devices and what `fudebako` keeps of each running instance's objects (the
/// supervision hooks).
struct Drivers {
    hw: Handle,
    /// Per driver (as `Children` numbers them).
    devices: Vec<Device>,
    /// The objects kept per driver while an instance runs, closed when it ends (Task 13's DMA
    /// object; none for the PS/2 controller, whose objects all go to the driver).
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
        };
        let (info, handles) = match self.devices.get(i) {
            Some(Device::I8042) => i8042_objects(ctx, self.hw).map_err(failed)?,
            None => return Err(failed(Error::Invalid)),
        };
        let device = device_channel(&info, &handles).map_err(failed)?;
        Ok(vec![("device", device)])
    }

    fn started(&mut self, ctx: &Ctx, _i: usize, node: &Node) {
        let paths: Vec<&str> = node.publish.iter().map(|(_, p)| p.as_str()).collect();
        ctx.log(format_args!("{} → {}", node.name, paths.join(" ")));
    }

    fn ended(&mut self, _ctx: &Ctx, i: usize, _node: &Node) {
        if let Some(kept) = self.kept.get_mut(i) {
            close(kept);
            kept.clear();
        }
    }
}

/// The `/svc/devices` control protocol's handler: every connection it accepts is a control
/// connection (spec §13.1).
struct Control<'a> {
    children: &'a mut Children,
    drivers: &'a Drivers,
}

impl Control<'_> {
    fn list(&self, header: &Header) -> Reply {
        // `devices` is numbered as the children are.
        let entries = (self.drivers.devices.iter().enumerate())
            .filter_map(|(i, device)| Some((i, device, self.children.node(i)?)))
            .map(|(i, device, node)| DriverEntry {
                name: &node.name,
                device: device.describe(),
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

    /// Kills the driver `name`'s running instance; `UNAVAILABLE` if none runs.
    fn restart(&mut self, name: &str) -> Status {
        let named = |i: &usize| self.children.node(*i).is_some_and(|n| n.name == name);
        let Some(i) = (0..self.children.len()).find(named) else {
            return NOT_FOUND;
        };
        if self.children.kill(i) {
            OK
        } else {
            UNAVAILABLE
        }
    }
}

impl Handler for Control<'_> {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        match (open.from, open.path) {
            (None, "") => Ok(kind::SERVICE),
            (None, _) => Err(NOT_FOUND),
            (Some(_), _) => Err(UNSUPPORTED),
        }
    }

    fn request(&mut self, _: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        close(handles);
        let header = Header::decode(msg).ok()?;
        Some(match header.ordinal {
            LIST => match devices::List::decode(msg) {
                Ok(_) => self.list(&header),
                Err(status) => Reply::status(&header, status),
            },
            RESTART => match Restart::decode(msg) {
                Ok(r) => {
                    let status = self.restart(r.name);
                    Reply::status(&header, status)
                }
                Err(status) => Reply::status(&header, status),
            },
            _ => Reply::status(&header, UNSUPPORTED),
        })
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
            Some(Match::Isa(name)) => {
                let _ = debug_format(log, format_args!("{}: no ISA device {name}", node.name));
                None
            }
            Some(Match::Pci { vendor, device }) => {
                let here = found
                    .iter()
                    .any(|f| f.vendor == *vendor && f.device == *device);
                let _ = debug_format(
                    log,
                    format_args!(
                        "{}: pci {vendor:04x}:{device:04x} {}; PCI drivers are not started yet",
                        node.name,
                        if here { "found" } else { "not found" }
                    ),
                );
                None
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
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return 2;
    };
    // Opens of /svc/devices wait in `outgoing` until the loop below runs.
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "cannot serve /svc/devices");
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
        view,
        scope: Some(scope),
        port,
        // Drivers never get it: they get their device's objects.
        hardware_authority: None,
        identity_authority: None,
        elf: None,
    };
    let Ok(mut children) = Children::new(nodes, false, CHILDREN_KEY) else {
        let _ = debug_write(log, "no timer");
        return 2;
    };
    // `fudebako` never escalates.
    let _ = children.start_with(&ctx, &mut drivers);

    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port_wait failed: {e:?}"));
                return 3;
            }
        };
        if server.owns(packet.key) {
            let mut control = Control {
                children: &mut children,
                drivers: &drivers,
            };
            server.dispatch(&packet, &mut control);
        } else if children.owns(packet.key) {
            let _ = children.packet_with(&ctx, &packet, &mut drivers);
        }
    }
}
