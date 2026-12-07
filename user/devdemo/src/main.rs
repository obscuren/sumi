//! The phase 6 demo (spec §12.3), started at boot by the `apps` supervisor with
//! `ns = /dev /svc/echo`. It shows the phase's services working together, then the keyboard
//! and mouse:
//!
//! 1. Opens `/dev/kbd0`, `/dev/mouse0` and `/dev/blk0`, each with `open_wait` for up to 10 s
//!    (the drivers may still be coming up).
//! 2. The disk: `GetInfo`, then reads sector 0 into an attached memory object and logs
//!    `blk0: 8192 sectors, sector 0 "SUMI…"`. Its connection is closed after.
//! 3. Calls `/svc/echo` with `ping` and logs `echo replied "ping"`.
//! 4. Loops forever on one port, watching the keyboard and mouse connections and a timer:
//!    - each key press and release is logged as `key <name> down|up`, with the names of
//!      `sumi_input::reader::key_name` (letters, digits, Enter, Space, Shift, Ctrl, Alt, the
//!      arrows) and `0x…` for any other key. Autorepeats (value 2) are not logged: a held key
//!      would flood the log.
//!    - mouse motion and buttons are summed (`sumi_input::reader::Motion`) and logged at most
//!      every 500 ms, as `mouse dx dy, buttons b` (b: the buttons held during the interval,
//!      bit 0 left, 1 right, 2 middle): the first event of an interval arms the timer for
//!      500 ms later, and its packet logs the sum. The wheel is not shown.
//!    - a connection the driver closed (it restarted, `PeerClosed`) is opened again, as spec
//!      §13.1 asks of clients, waiting up to 10 s for it to reappear.
//!    - a device is never given up on: one that cannot be opened (at start or after its
//!      driver closed it) or watched is tried again later, on a retry timer, after 1 s,
//!      doubling up to 32 s, for as long as the demo runs.
//!    - any other read error (the demo's own trouble, such as a full handle table or job) is
//!      logged and leaves the connection as it is: it is watched again after the same
//!      backoff, not at once, so a lasting error cannot make the loop spin.
//!
//! Every step that fails is logged and skipped; the loop runs with whatever opened. It
//! serves nothing (no `outgoing`), so it has no opens to admit. It never busy-loops: each
//! wake is a packet, and each packet reads at most [`READS_PER_WAKE`] messages before the
//! connection is watched again.
//!
//! Bootstrap: `debug_log`, `ns`.
//!
//! Exit codes (it never exits otherwise): 1 a bootstrap handle is missing; 2 no port or
//! timer; 3 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::MSG_MAX_HANDLES;
use sumi_input::reader::{Motion, key_name};
use sumi_proto::block::{self, AttachVmo, Attached, GetInfo, Info, Io};
use sumi_proto::echo::Echo;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::input::{self, Events};
use sumi_proto::{OK, Status};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, WAIT_FOREVER, bootstrap,
    call, channel_read, clock_get, deadline_after, debug_format, debug_write, handle_close,
    handle_duplicate, ns, port_create, port_wait, rights, timer_create, timer_set, vmo_create,
    vmo_read, wait_async,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long each device (and the echo service) may take to appear.
const OPEN_NS: u64 = 10 * SECOND;
/// How long any one answer may take.
const ANSWER_NS: u64 = 10 * SECOND;
/// The interval mouse motion is summed over.
const SUMMARY_NS: u64 = 500 * MS;
/// The most input messages read per packet before the connection is watched again.
const READS_PER_WAKE: usize = 64;
/// The first wait before a device is tried again (opened, or watched after a read error), and
/// the most that wait grows to, doubling after each try that fails.
const RETRY_FIRST_NS: u64 = SECOND;
const RETRY_MAX_NS: u64 = 32 * SECOND;
/// Port keys.
const KEY_TIMER: u64 = 0;
const KEY_KBD: u64 = 1;
const KEY_MOUSE: u64 = 2;
const KEY_RETRY: u64 = 3;
const PAGE: u64 = 4096;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// A status, by name, for a log line.
fn st(status: Status) -> String {
    StatusName(status).to_string()
}

/// Opens `path` through `view`, waiting up to [`OPEN_NS`] for it to appear; logs a failure.
fn open(log: Handle, view: Handle, path: &str) -> Option<Handle> {
    match ns::open_wait(view, path, 0, deadline_after(OPEN_NS)) {
        Ok((conn, _)) => Some(conn),
        Err(s) => {
            let _ = debug_format(log, format_args!("cannot open {path}: {}", st(s)));
            None
        }
    }
}

/// `call` of `request` with `handles` on `conn`; the reply's bytes, in `reply`.
fn request<'a>(
    conn: Handle,
    request: &mut [u8],
    handles: &[Handle],
    reply: &'a mut [u8],
) -> Result<&'a [u8], String> {
    let info = call(
        conn,
        request,
        handles,
        reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(&reply[..(info.bytes as usize).min(reply.len())])
}

/// The status of a bare-header reply.
fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// The disk on `conn`: its sector count, and the first 4 bytes of sector 0 (read by DMA into
/// a memory object attached for it, which is detached when it is closed).
fn disk(conn: Handle) -> Result<(u64, [u8; 4]), String> {
    let mut msg = [0u8; 64];
    let mut reply = [0u8; 64];
    let n = GetInfo.encode(&mut msg).map_err(st)?;
    let info = request(conn, &mut msg[..n], &[], &mut reply)
        .and_then(|r| Info::decode(r).map_err(|_| format!("GetInfo: {}", st(status_of(r)))))?;
    let vmo = vmo_create(PAGE).map_err(|e| format!("memory object: {e:?}"))?;
    let result = (|| {
        let dup = handle_duplicate(vmo, rights::READ | rights::WRITE | rights::TRANSFER)
            .map_err(|e| format!("duplicate: {e:?}"))?;
        let n = AttachVmo.encode(&mut msg).map_err(st)?;
        let attached = request(conn, &mut msg[..n], &[dup], &mut reply);
        let id = match attached {
            Ok(r) => {
                Attached::decode(r)
                    .map_err(|_| format!("AttachVmo: {}", st(status_of(r))))?
                    .id
            }
            Err(e) => {
                // If `call` failed before its write, the duplicate is still ours. If it failed
                // after (no reply in time, or the driver closed), the duplicate moved with the
                // request: its value names nothing here any more, and the slot's generation
                // makes this close `BadHandle`, never a close of another object.
                close(&[dup]);
                return Err(format!("AttachVmo: {e}"));
            }
        };
        let io = Io {
            id,
            offset: 0,
            sector: 0,
            count: 1,
        };
        let n = io.encode(block::READ, &mut msg).map_err(st)?;
        let status = status_of(request(conn, &mut msg[..n], &[], &mut reply)?);
        if status != OK {
            return Err(format!("read sector 0: {}", st(status)));
        }
        let mut head = [0u8; 4];
        vmo_read(vmo, 0, &mut head).map_err(|e| format!("vmo_read: {e:?}"))?;
        Ok((info.sectors, head))
    })();
    close(&[vmo]);
    result
}

/// Calls `/svc/echo` with `ping`: the bytes that came back.
fn echo(conn: Handle) -> Result<String, String> {
    let mut msg = [0u8; HEADER_LEN + 4 + 4];
    let n = Echo { bytes: b"ping" }.encode(&mut msg).map_err(st)?;
    let mut reply = [0u8; 64];
    let r = request(conn, &mut msg[..n], &[], &mut reply)?;
    let back = Echo::decode(r).map_err(|_| format!("Echo: {}", st(status_of(r))))?;
    core::str::from_utf8(back.bytes)
        .map(String::from)
        .map_err(|_| format!("Echo: not text: {:x?}", back.bytes))
}

/// An input device: its path, and its connection while it has one.
struct Device {
    path: &'static str,
    key: u64,
    conn: Option<Handle>,
    /// When to try it again, if it waits for that: open it if it has no connection, else
    /// watch its connection again (after a read error).
    retry_at: Option<u64>,
    /// The wait before the next try, if this one fails.
    backoff: u64,
}

impl Device {
    fn new(path: &'static str, key: u64) -> Device {
        Device {
            path,
            key,
            conn: None,
            retry_at: None,
            backoff: RETRY_FIRST_NS,
        }
    }
}

/// The demo's loop state.
struct Demo {
    log: Handle,
    view: Handle,
    port: Handle,
    timer: Handle,
    /// Whether the timer is armed for the current motion interval.
    timer_armed: bool,
    motion: Motion,
    devices: [Device; 2],
    /// The timer that tries lost or stalled devices again, and whether it is watched (a
    /// packet is one-shot).
    retry_timer: Handle,
    retry_watched: bool,
    /// The buffer input messages are read into, reused for every read.
    buf: Vec<u8>,
}

impl Demo {
    /// Watches device `i`'s connection on the port; if that fails, logs it, lets the
    /// connection go and tries again later.
    fn watch(&mut self, i: usize) {
        let dev = &mut self.devices[i];
        let Some(conn) = dev.conn else { return };
        if let Err(e) = wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, dev.key) {
            let _ = debug_format(self.log, format_args!("cannot watch {}: {e:?}", dev.path));
            close(&[conn]);
            dev.conn = None;
            self.later(i);
        }
    }

    /// Tries device `i` again after its backoff (which then doubles, up to
    /// [`RETRY_MAX_NS`]).
    fn later(&mut self, i: usize) {
        let dev = &mut self.devices[i];
        dev.retry_at = Some(clock_get().saturating_add(dev.backoff));
        dev.backoff = (dev.backoff * 2).min(RETRY_MAX_NS);
        self.arm_retry();
    }

    /// Sets the retry timer to the earliest try due, and watches it.
    fn arm_retry(&mut self) {
        let Some(at) = self.devices.iter().filter_map(|d| d.retry_at).min() else {
            return;
        };
        let armed = timer_set(self.retry_timer, at).and_then(|()| {
            if !self.retry_watched {
                wait_async(self.retry_timer, SIG_SIGNALED, self.port, KEY_RETRY)?;
                self.retry_watched = true;
            }
            Ok(())
        });
        if let Err(e) = armed {
            let _ = debug_format(self.log, format_args!("retry timer: {e:?}"));
        }
    }

    /// The retry timer fired: tries every device whose time has come. One with no connection
    /// is opened (one attempt, no waiting for it to appear); one whose read failed is watched
    /// again.
    fn retry(&mut self) {
        self.retry_watched = false;
        let now = clock_get();
        for i in 0..self.devices.len() {
            let dev = &mut self.devices[i];
            if dev.retry_at.is_none_or(|at| at > now) {
                continue;
            }
            dev.retry_at = None;
            if dev.conn.is_some() {
                self.watch(i);
                continue;
            }
            match ns::open(self.view, dev.path, 0, deadline_after(ANSWER_NS)) {
                Ok((conn, _)) => {
                    dev.conn = Some(conn);
                    dev.backoff = RETRY_FIRST_NS;
                    let _ = debug_format(self.log, format_args!("{} open again", dev.path));
                    self.watch(i);
                }
                Err(_) => self.later(i),
            }
        }
        self.arm_retry();
    }

    /// Reads the messages queued on device `i` (at most [`READS_PER_WAKE`]), logging keys and
    /// summing motion; then watches it again, or opens it again if its driver closed it.
    fn input(&mut self, i: usize) {
        let Some(conn) = self.devices[i].conn else {
            return;
        };
        let path = self.devices[i].path;
        // Taken for the loop (`event` needs `self`), and put back after: no allocation.
        let mut buf = core::mem::take(&mut self.buf);
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut closed = false;
        let mut failed = false;
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    self.devices[i].backoff = RETRY_FIRST_NS;
                    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                    let msg = &buf[..(info.bytes as usize).min(buf.len())];
                    match Events::decode(msg) {
                        Ok(events) => events.events.iter().for_each(|e| self.event(e)),
                        Err(s) => {
                            let _ = debug_format(
                                self.log,
                                format_args!("{path}: not an Events message: {}", st(s)),
                            );
                        }
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(Error::PeerClosed) => {
                    closed = true;
                    break;
                }
                // Its own trouble, not the driver's: the connection stays, and is watched
                // again only after a backoff (a lasting error must not make the loop spin).
                Err(e) => {
                    let _ = debug_format(
                        self.log,
                        format_args!(
                            "{path}: read: {e:?}; reading again in {} ms",
                            self.devices[i].backoff / MS
                        ),
                    );
                    failed = true;
                    break;
                }
            }
        }
        self.buf = buf;
        if closed {
            close(&[conn]);
            let _ = debug_format(self.log, format_args!("{path} closed; opening it again"));
            self.devices[i].conn = open(self.log, self.view, path);
            if self.devices[i].conn.is_none() {
                self.later(i);
                return;
            }
            self.devices[i].backoff = RETRY_FIRST_NS;
        } else if failed {
            self.later(i);
            return;
        }
        self.watch(i);
    }

    /// One input event: a key press or release is logged; motion and buttons are summed.
    fn event(&mut self, e: &input::InputEvent) {
        if e.kind == input::KEY {
            let state = match e.value {
                1 => "down",
                0 => "up",
                _ => return,
            };
            let _ = match key_name(e.code) {
                Some(name) => debug_format(self.log, format_args!("key {name} {state}")),
                None => debug_format(self.log, format_args!("key {:#04x} {state}", e.code)),
            };
        } else if self.motion.add(e) && !self.timer_armed {
            self.timer_armed = timer_set(self.timer, deadline_after(SUMMARY_NS)).is_ok()
                && wait_async(self.timer, SIG_SIGNALED, self.port, KEY_TIMER).is_ok();
        }
    }

    /// The timer fired: logs the interval's motion.
    fn summary(&mut self) {
        self.timer_armed = false;
        if let Some(s) = self.motion.take() {
            let _ = debug_format(
                self.log,
                format_args!("mouse {} {}, buttons {}", s.dx, s.dy, s.buttons),
            );
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_write(log, "no ns");
        return 1;
    };
    let (Ok(port), Ok(timer), Ok(retry_timer)) = (port_create(), timer_create(), timer_create())
    else {
        let _ = debug_write(log, "no port or timer");
        return 2;
    };

    let mut devices = [
        Device::new("/dev/kbd0", KEY_KBD),
        Device::new("/dev/mouse0", KEY_MOUSE),
    ];
    for dev in &mut devices {
        dev.conn = open(log, view, dev.path);
    }
    if let Some(blk) = open(log, view, "/dev/blk0") {
        let _ = match disk(blk) {
            Ok((sectors, head)) => {
                let text: String = head
                    .iter()
                    .map(|&b| if b.is_ascii_graphic() { b as char } else { '.' })
                    .collect();
                debug_format(
                    log,
                    format_args!("blk0: {sectors} sectors, sector 0 \"{text}…\""),
                )
            }
            Err(e) => debug_format(log, format_args!("blk0: {e}")),
        };
        close(&[blk]);
    }
    if let Some(conn) = open(log, view, "/svc/echo") {
        let _ = match echo(conn) {
            Ok(back) => debug_format(log, format_args!("echo replied \"{back}\"")),
            Err(e) => debug_format(log, format_args!("echo: {e}")),
        };
        close(&[conn]);
    }

    let mut demo = Demo {
        log,
        view,
        port,
        timer,
        timer_armed: false,
        motion: Motion::new(),
        devices,
        retry_timer,
        retry_watched: false,
        buf: vec![0u8; HEADER_LEN + 1 + 16 * input::MAX_EVENTS],
    };
    for i in 0..demo.devices.len() {
        if demo.devices[i].conn.is_some() {
            demo.watch(i);
        } else {
            demo.later(i);
        }
    }
    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return 3;
            }
        };
        match packet.key {
            KEY_TIMER => demo.summary(),
            KEY_RETRY => demo.retry(),
            key => {
                if let Some(i) = demo.devices.iter().position(|d| d.key == key) {
                    demo.input(i);
                }
            }
        }
    }
}
