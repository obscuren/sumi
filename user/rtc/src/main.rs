//! The CMOS real-time clock driver (`rtc`, consoles spec §11.1), started by `devd` for
//! `isa:rtc`.
//!
//! Bootstrap: `debug_log`; `outgoing` (its node `rtc` is opened through it); `device` (the
//! `DeviceInfo` message: no interrupt, one I/O port object over ports 0x70 and 0x71).
//!
//! It serves `outgoing` through `sumi_rt::serve::Server`:
//! - `Open("rtc", NODE)` on `outgoing` (which only `devd` can send) makes the node
//!   connection `devd` binds at `/dev/rtc0`; an empty-path open on that connection (what the
//!   namespace service forwards for `/dev/rtc0`) makes a client. Any other open is
//!   `NOT_FOUND`, `NODE` anywhere but `outgoing` is `ACCESS_DENIED`, and a client opens
//!   nothing (`UNSUPPORTED`). Any number of clients read the clock at once.
//! - `GetTime` on a client reads the CMOS then (`sumi_rtc::read_stable`, at most a few
//!   hundred microseconds; every client's request is served in turn by this one thread) and
//!   answers a `Time` of whole seconds. A torn read (no two readings agree), a stuck update
//!   flag or a reading that is no time (`to_unix` refuses it) is `IO`. Anything else is
//!   `UNSUPPORTED`, and what does not decode `BAD_MESSAGE`.
//!
//! The century register is not read (no path gives user space the FADT's): years are 2000
//! to 2099 (ruling H19; a follow-up lifts it before 2100).
//!
//! Exit codes: 1 a bootstrap handle is missing (or an `ns` one is there: a driver must have
//! none) or the device is not the clock; 2 no port or server; 3 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(target_arch = "x86_64")]
use sumi_proto::device::Bus;
use sumi_proto::dir;
use sumi_proto::from_error;
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::rtc::{GET_TIME, GetTime, Time};
use sumi_proto::{BAD_MESSAGE, IO, NOT_FOUND, Status, UNAVAILABLE, UNSUPPORTED, kind};
use sumi_rt::driver::holds_no_namespace;
#[cfg(target_arch = "x86_64")]
use sumi_rt::driver::{IoPorts, take_device};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, bootstrap, debug_format, debug_write, handle_close, lifecycle,
    port_create,
};

/// The node `devd` binds at `/dev/rtc0` (`publish = rtc:/dev/rtc0`).
const NODE: &str = "rtc";
/// The CMOS index port (bit 7 is the NMI mask: kept clear) and its data port.
#[cfg(target_arch = "x86_64")]
const INDEX: u16 = 0x70;
#[cfg(target_arch = "x86_64")]
const DATA: u16 = 0x71;

/// What a connection is.
#[derive(Clone, Copy)]
enum Conn {
    /// The one `devd` binds.
    Node,
    /// A reader of the clock.
    Client,
}

#[cfg(target_arch = "aarch64")]
enum Clock {
    Pl031(u64),
    Firmware(i64),
}

struct Rtc {
    #[cfg(target_arch = "aarch64")]
    clock: Clock,
    #[cfg(target_arch = "x86_64")]
    ports: IoPorts,
    conns: BTreeMap<u64, Conn>,
}

impl Rtc {
    /// The clock now, in Unix seconds; `IO` if a port failed or the registers hold no time.
    #[cfg(target_arch = "aarch64")]
    fn now(&self) -> Result<i64, Status> {
        match self.clock {
            // SAFETY: devd supplied a read-only PL031 page, mapped until exit.
            // RTCDR at offset zero counts seconds since the Unix epoch.
            Clock::Pl031(base) => Ok(i64::from(unsafe { (base as *const u32).read_volatile() })),
            Clock::Firmware(epoch) => epoch
                .checked_add((sumi_rt::clock_get() / 1_000_000_000) as i64)
                .ok_or(IO),
        }
    }
    #[cfg(target_arch = "x86_64")]
    fn now(&self) -> Result<i64, Status> {
        let mut failed = false;
        let cmos = sumi_rtc::read_stable(|reg| {
            // One byte each: the register's index (NMI left enabled), then its value.
            let read = self
                .ports
                .write8(INDEX, reg & 0x7F)
                .and_then(|()| self.ports.read8(DATA));
            read.unwrap_or_else(|_| {
                failed = true;
                0
            })
        });
        match cmos {
            Some(cmos) if !failed => sumi_rtc::to_unix(&cmos).ok_or(IO),
            // A port failed, the readings never agreed or the update flag never cleared.
            _ => Err(IO),
        }
    }
}

impl Handler for Rtc {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let node = open.flags & dir::NODE != 0;
        let conn = match open.from {
            None if open.path == NODE => Conn::Node,
            None => return Err(NOT_FOUND),
            Some(from) => match self.conns.get(&from) {
                Some(Conn::Node) if open.path.is_empty() => Conn::Client,
                Some(Conn::Node) => return Err(NOT_FOUND),
                Some(Conn::Client) => return Err(UNSUPPORTED),
                None => return Err(UNAVAILABLE),
            },
        };
        // A node connection comes only from `outgoing`; a client never has `NODE`.
        if node != matches!(conn, Conn::Node) {
            return Err(from_error(Error::AccessDenied));
        }
        self.conns.insert(open.conn, conn);
        Ok(kind::SERVICE)
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        for &h in handles {
            let _ = handle_close(h);
        }
        let header = Header::decode(msg).ok()?;
        let status = |s| Some(Reply::status(&header, s));
        if !matches!(self.conns.get(&conn), Some(Conn::Client)) || header.ordinal != GET_TIME {
            return status(UNSUPPORTED);
        }
        if GetTime::decode(msg).is_err() {
            return status(BAD_MESSAGE);
        }
        let unix_seconds = match self.now() {
            Ok(s) => s,
            Err(s) => return status(s),
        };
        let mut bytes = vec![0u8; HEADER_LEN + 12];
        let n = Time {
            unix_seconds,
            nanos: 0,
        }
        .encode(&mut bytes);
        let sent = n.and_then(|n| {
            bytes.truncate(n);
            set_txid(&mut bytes, header.txid)
        });
        match sent {
            Ok(()) => Some(Reply {
                bytes,
                handles: Vec::new(),
            }),
            Err(s) => status(s),
        }
    }

    fn closed(&mut self, conn: u64) {
        self.conns.remove(&conn);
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
    #[cfg(target_arch = "aarch64")]
    let clock = if let Some(page) = boot.take("pl031") {
        let Ok(base) = sumi_rt::vm::map_anywhere(page, 4096, 0) else {
            return 1;
        };
        let _ = handle_close(page);
        Clock::Pl031(base)
    } else {
        let Some(time) = boot.take("boot_time") else {
            return 1;
        };
        let mut bytes = [0; 8];
        if sumi_rt::vmo_read(time, 0, &mut bytes).is_err() {
            return 1;
        }
        let _ = handle_close(time);
        Clock::Firmware(i64::from_le_bytes(bytes))
    };
    #[cfg(target_arch = "x86_64")]
    let ports = {
        let (info, handles) = match take_device(&mut boot) {
            Ok(d) => d,
            Err(e) => {
                let _ = debug_format(log, format_args!("no device: {e:?}"));
                return 1;
            }
        };
        if !matches!(info.bus, Bus::Isa { name } if name.as_str() == "rtc") {
            let _ = debug_write(log, "not the CMOS clock");
            return 1;
        }
        let mut io = handles.io.into_iter();
        let (Some(ports), None) = (io.next(), io.next()) else {
            let _ = debug_write(log, "not one I/O port object");
            return 1;
        };
        ports
    };
    let own = lifecycle::take();
    let Ok(port) = port_create() else {
        return 2;
    };
    let Ok(mut server) = Server::new(port, outgoing) else {
        return 2;
    };
    server.set_log(log);
    let mut rtc = Rtc {
        #[cfg(target_arch = "x86_64")]
        ports,
        #[cfg(target_arch = "aarch64")]
        clock,
        conns: BTreeMap::new(),
    };
    // A `STOP` on its `lifecycle` (shutdown spec §6.5): nothing to save; it exits at once.
    match server.run_until_stop(&mut rtc, own) {
        Ok(_) => 0,
        Err(error) => {
            let _ = debug_format(log, format_args!("port failed: {error:?}"));
            3
        }
    }
}
