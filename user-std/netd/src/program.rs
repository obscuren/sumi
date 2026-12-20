//! The program (see the crate docs of `main.rs`): the kernel behind `netd::sys::Sys`, the
//! server's handler, and the port loop. Every decision is the library's.

use std::collections::BTreeMap;
use std::process::ExitCode;

use netd::conf::{self, NetConf};
use netd::device::{FirstOpen, first_open};
use netd::iface::{NET0, Stack};
use netd::sys::Sys;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::net::{self, CONFIGURE, Configure, GetStatus, STATUS, Setting};
use sumi_proto::{NOT_FOUND, OK, Status, UNSUPPORTED, dir, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, WAIT_FOREVER,
    bootstrap, channel_read, channel_write, clock_get, deadline_after, debug_format, debug_write,
    handle_close, handle_duplicate, ns, port_create, port_wait, random_get, rights, stream_read,
    stream_write, timer_create, timer_set, vmo_create, vmo_read, vmo_write, wait_async,
};

/// The driver's connection.
const KEY_DRIVER: u64 = 1;
/// The timer: smoltcp's next deadline, the device's and the fallback's waits, the next reopen.
const KEY_TIMER: u64 = 2;
/// The lifecycle channel (shutdown spec §6.5).
const KEY_LIFECYCLE: u64 = 3;

const NET_PATH: &str = "/dev/net0";
const CONF_PATH: &str = "/etc/net.conf";
const MS: u64 = 1_000_000;
/// How long the first open waits for the node (a driver restarting as `netd` starts).
const OPEN_FIRST_NS: u64 = 2_000 * MS;
/// How long one open of the node may take.
const OPEN_NS: u64 = 1_000 * MS;
/// How often the node is opened again while the driver is gone.
const REOPEN_NS: u64 = 200 * MS;
/// The most packets handled in one turn beyond the first, and driver messages read per packet.
const DRAIN: usize = 64;
const DRIVER_BATCH: usize = 64;
/// The exit code that asks for a restart (`net0` asked up with no device).
const EXIT_RESTART: u8 = 7;

/// The kernel behind the library's seam.
struct Kernel;

impl Sys for Kernel {
    fn stream_read(&mut self, h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
        stream_read(h, buf)
    }

    fn stream_write(&mut self, h: Handle, bytes: &[u8]) -> Result<usize, Error> {
        stream_write(h, bytes)
    }

    fn channel_write(&mut self, h: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error> {
        channel_write(h, bytes, handles)
    }

    fn close(&mut self, h: Handle) {
        let _ = handle_close(h);
    }

    fn pool_create(&mut self, bytes: u64) -> Result<(Handle, Handle), Error> {
        let own = vmo_create(bytes)?;
        match handle_duplicate(own, rights::READ | rights::WRITE | rights::TRANSFER) {
            Ok(lend) => Ok((own, lend)),
            Err(e) => {
                let _ = handle_close(own);
                Err(e)
            }
        }
    }

    fn pool_read(&mut self, pool: Handle, at: u64, buf: &mut [u8]) -> Result<(), Error> {
        vmo_read(pool, at, buf)
    }

    fn pool_write(&mut self, pool: Handle, at: u64, bytes: &[u8]) -> Result<(), Error> {
        vmo_write(pool, at, bytes)
    }

    fn now(&self) -> u64 {
        clock_get()
    }
}

/// What a connection may do: decided by how it was opened (NET5), never by a uid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    /// `/svc/net`.
    Plain,
    /// The node `admin`, from the supervisor's `NODE` open.
    AdminNode,
    /// `/admin/net`: an open of `""` on the node.
    Admin,
}

struct Netd {
    stack: Stack,
    kernel: Kernel,
    access: BTreeMap<u64, Access>,
    /// Started without `/dev/net0` (none was bound in its view).
    no_device: bool,
    exit: Option<u8>,
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

impl Netd {
    fn plain(&mut self, header: &Header, msg: &[u8]) -> Reply {
        match header.ordinal {
            STATUS if GetStatus::decode(msg).is_ok() => {
                let mut bytes = vec![0u8; 2048];
                match self.stack.status(clock_get()).encode(&mut bytes) {
                    Ok(n) => {
                        bytes.truncate(n);
                        let _ = set_txid(&mut bytes, header.txid);
                        Reply {
                            bytes,
                            handles: Vec::new(),
                        }
                    }
                    Err(s) => Reply::status(header, s),
                }
            }
            STATUS => Reply::status(header, sumi_proto::BAD_MESSAGE),
            // `SOCKET` and the rest: milestone 2 Task 7.
            _ => Reply::status(header, UNSUPPORTED),
        }
    }

    fn admin(&mut self, header: &Header, msg: &[u8]) -> Reply {
        match (header.ordinal, Configure::decode(msg)) {
            // The recovery of a start without a device: exit to be started again.
            (CONFIGURE, Ok(c)) if c.iface == NET0 && c.setting == Setting::Up && self.no_device => {
                self.exit = Some(EXIT_RESTART);
                Reply::status(header, OK)
            }
            // Grants, configuration and the socket list: milestone 2 Task 8.
            _ => Reply::status(header, UNSUPPORTED),
        }
    }
}

impl Handler for Netd {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let node = open.flags & dir::NODE != 0;
        let access = match (open.from, open.path, node) {
            (None, "", false) => Access::Plain,
            // Only its supervisor sends a `NODE` open on `outgoing`, and on its own behalf.
            (None, net::ADMIN_NODE, true) if open.on_behalf_of.is_none() => Access::AdminNode,
            (None, _, _) => return Err(NOT_FOUND),
            (Some(from), path, _) => match self.access.get(&from) {
                Some(Access::AdminNode) if path.is_empty() => Access::Admin,
                Some(Access::AdminNode) => return Err(NOT_FOUND),
                _ => return Err(UNSUPPORTED),
            },
        };
        self.access.insert(open.conn, access);
        Ok(kind::SERVICE)
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        _info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        // Task 6 keeps no handle a client sends.
        close(handles);
        let header = Header::decode(msg).ok()?;
        Some(match self.access.get(&conn).copied() {
            Some(Access::Plain) => self.plain(&header, msg),
            Some(Access::Admin) => self.admin(&header, msg),
            Some(Access::AdminNode) | None => Reply::status(&header, UNSUPPORTED),
        })
    }

    fn closed(&mut self, conn: u64) {
        self.access.remove(&conn);
    }
}

/// `/etc/net.conf`, or DHCP on `net0` without one or with one that is refused.
fn read_conf(log: Handle) -> NetConf {
    let default = || conf::parse("").expect("an empty file parses");
    match std::fs::read_to_string(CONF_PATH) {
        Ok(text) => conf::parse(&text).unwrap_or_else(|e| {
            let _ = debug_format(
                log,
                format_args!(
                    "netd: {CONF_PATH} line {}: {}; net0 uses DHCP",
                    e.line, e.why
                ),
            );
            default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => default(),
        Err(e) => {
            let _ = debug_format(
                log,
                format_args!("netd: cannot read {CONF_PATH}: {e}; net0 uses DHCP"),
            );
            default()
        }
    }
}

/// The port loop's state beside the handler.
struct Loop {
    log: Handle,
    port: Handle,
    view: Handle,
    timer: Handle,
    /// The deadline the timer is set to, and whether a packet for it is watched.
    armed: Option<u64>,
    watched: bool,
    /// When `/dev/net0` is opened again (the driver is gone).
    reopen_at: Option<u64>,
}

impl Loop {
    fn say(&self, lines: Vec<String>) {
        for line in lines {
            let _ = debug_write(self.log, &line);
        }
    }

    /// Starts the device on `conn` and watches it.
    fn attach(&mut self, n: &mut Netd, conn: Handle) {
        let now = clock_get();
        let started = n
            .stack
            .attach(&mut n.kernel, conn)
            .and_then(|()| wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY_DRIVER));
        match started {
            Ok(()) => self.reopen_at = None,
            Err(e) => {
                let _ = debug_format(self.log, format_args!("netd: {NET_PATH}: {e:?}"));
                // The device closed `conn` if it could not start; else it is closed here.
                if n.stack.driver().is_some() {
                    n.stack.driver_gone(&mut n.kernel);
                }
                self.reopen_at = Some(now.saturating_add(REOPEN_NS));
            }
        }
    }

    /// Opens `/dev/net0` again if its time has come.
    fn reopen(&mut self, n: &mut Netd) {
        let now = clock_get();
        if !self.reopen_at.is_some_and(|at| at <= now) {
            return;
        }
        match ns::open(self.view, NET_PATH, 0, deadline_after(OPEN_NS)) {
            Ok((conn, _)) => self.attach(n, conn),
            Err(_) => self.reopen_at = Some(clock_get().saturating_add(REOPEN_NS)),
        }
    }

    /// Reads what the driver sent; a closed connection lets the device go.
    fn driver(&mut self, n: &mut Netd) {
        let Some(conn) = n.stack.driver() else {
            return;
        };
        let mut buf = vec![0u8; sumi_abi::MSG_MAX_BYTES];
        let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        for _ in 0..DRIVER_BATCH {
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    close(&handles[..(info.handles as usize).min(handles.len())]);
                    let len = (info.bytes as usize).min(buf.len());
                    n.stack
                        .driver_message(&mut n.kernel, &buf[..len], clock_get());
                }
                Err(Error::ShouldWait) => break,
                Err(Error::PeerClosed) => {
                    n.stack.driver_gone(&mut n.kernel);
                    self.reopen_at = Some(clock_get());
                    return;
                }
                Err(e) => {
                    let _ = debug_format(self.log, format_args!("netd: reading the driver: {e:?}"));
                    break;
                }
            }
        }
        if let Err(e) = wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY_DRIVER) {
            let _ = debug_format(self.log, format_args!("netd: watching the driver: {e:?}"));
        }
    }

    /// Sets the timer to the next deadline.
    fn arm(&mut self, n: &mut Netd) {
        let now = clock_get();
        let at = match (n.stack.poll_at(now), self.reopen_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let Some(at) = at else {
            return;
        };
        if self.armed == Some(at) && self.watched {
            return;
        }
        let armed = timer_set(self.timer, at).and_then(|()| {
            if !self.watched {
                wait_async(self.timer, SIG_SIGNALED, self.port, KEY_TIMER)?;
                self.watched = true;
            }
            Ok(())
        });
        match armed {
            Ok(()) => self.armed = Some(at),
            Err(e) => {
                let _ = debug_format(self.log, format_args!("netd: timer: {e:?}"));
            }
        }
    }
}

/// Whether `packet` is the lifecycle channel's and carries a `STOP` (else it is watched again).
fn stop_asked(own: Option<Handle>, port: Handle, packet: &Packet) -> bool {
    match own {
        Some(own) if packet.key == KEY_LIFECYCLE => {
            sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some()
        }
        _ => false,
    }
}

fn handle(l: &mut Loop, n: &mut Netd, server: &mut Server, packet: &Packet) {
    match packet.key {
        KEY_DRIVER => l.driver(n),
        KEY_TIMER => {
            l.watched = false;
            l.armed = None;
        }
        KEY_LIFECYCLE => {}
        key if server.owns(key) => server.dispatch(packet, n),
        _ => {}
    }
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let (Some(outgoing), Some(view)) = (boot.take("outgoing"), boot.take("ns")) else {
        let _ = debug_write(log, "netd: a bootstrap handle is missing");
        return ExitCode::from(1);
    };
    let conf = read_conf(log);
    let mut seed = [0u8; 8];
    // Without the kernel's randomness smoltcp's seed is the clock: its ports and sequence
    // numbers are still its own, only easier to guess.
    if random_get(&mut seed).is_err() {
        seed = clock_get().to_le_bytes();
    }
    let (Ok(port), Ok(timer)) = (port_create(), timer_create()) else {
        let _ = debug_write(log, "netd: no port or timer");
        return ExitCode::from(3);
    };
    let own = sumi_rt::lifecycle::take();
    if let Some(own) = own
        && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("netd: cannot watch lifecycle: {e:?}"));
    }
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "netd: cannot serve /svc/net");
        return ExitCode::from(3);
    };
    server.set_log(log);
    let mut n = Netd {
        stack: Stack::new(&conf, u64::from_le_bytes(seed), clock_get()),
        kernel: Kernel,
        access: BTreeMap::new(),
        no_device: false,
        exit: None,
    };
    let mut l = Loop {
        log,
        port,
        view,
        timer,
        armed: None,
        watched: false,
        reopen_at: None,
    };
    match ns::open_wait(view, NET_PATH, 0, deadline_after(OPEN_FIRST_NS)) {
        Ok((conn, _)) => l.attach(&mut n, conn),
        Err(status) => match first_open(status) {
            FirstOpen::NoDevice => {
                n.no_device = true;
                let _ = debug_write(log, "netd: no network device");
            }
            // The driver is restarting or slow, or an earlier `netd`'s connection is not
            // closed yet (the driver serves one client): try again, as after a restart.
            FirstOpen::Retry => {
                let _ = debug_format(log, format_args!("netd: {NET_PATH}: {status:?}; retrying"));
                l.reopen_at = Some(clock_get().saturating_add(REOPEN_NS));
            }
        },
    }
    loop {
        n.stack.poll(&mut n.kernel, clock_get());
        l.say(n.stack.take_log());
        if let Some(code) = n.exit.take() {
            let _ = debug_write(log, "netd: net0 asked up with no device; starting again");
            return ExitCode::from(code);
        }
        l.arm(&mut n);
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("netd: port failed: {e:?}"));
                return ExitCode::from(4);
            }
        };
        if stop_asked(own, port, &packet) {
            return ExitCode::SUCCESS;
        }
        handle(&mut l, &mut n, &mut server, &packet);
        for _ in 0..DRAIN {
            match port_wait(port, 0) {
                Ok(p) if stop_asked(own, port, &p) => return ExitCode::SUCCESS,
                Ok(p) => handle(&mut l, &mut n, &mut server, &p),
                Err(_) => break,
            }
        }
        l.reopen(&mut n);
    }
}
