//! A test screen for the consoles boot (plan 7c Task 4; Task 5's `consoled` takes its place).
//! Its one argument is its screen, 1–5; the boot runs it as `screen1` … `screen5` (ruling H5).
//!
//! 1. Instance 3 first checks that a screen program cannot mark a screen (invariant D8): on a
//!    screen connection (`/svc/display`) `SetMark` is answered `AccessDenied`
//!    (`from_error(Error::AccessDenied)`, ruling H4), and `/admin/display/marks` is not in its
//!    view (`NOT_FOUND`). Then it logs `mark refused`; otherwise it says what it got and exits
//!    with 2.
//! 2. Opens `/svc/display` (`open_wait`, again and again while `dispd` is not there), attaches
//!    as its screen, maps the pixel object, draws its picture (a colour from its number, with
//!    a pattern, so that a copy that is off by a row or a column does not match), sends one
//!    whole-screen `Damage` and logs `attached N`.
//! 3. Then it reads its events: on `Front` it draws its picture again and sends a whole-screen
//!    `Damage` (ruling H6), at once if its last damage was `Shown`, else once that `Shown` comes
//!    (it never draws between a `Damage` and its `Shown`: plan 7c Review Focus 2). Other events
//!    change nothing.
//! 4. When the connection closes (`dispd` ended), it lets the object go and attaches again
//!    (ruling H6), from step 2.
//!
//! Exit codes: 1 a bootstrap handle or the argument is missing or bad; 2 a mark check failed;
//! 3 an attach failed (the supervisor starts it again).

use std::process::ExitCode;

use sumi_proto::header::Header;
use sumi_proto::screen::{Attach, Attached, Damage, FRONT, MARK_LOGIN, Rect, SHOWN, SetMark};
use sumi_proto::{NOT_FOUND, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap,
    call, channel_read, channel_write, deadline_after, debug_format, handle_close, ns, vm,
    wait_one,
};

const SECOND: u64 = 1_000_000_000;
/// How long one wait for `/svc/display` or an answer may take.
const WAIT_NS: u64 = 10 * SECOND;
/// The pause before `/svc/display` is opened again after an open failed.
const RETRY_MS: u64 = 50;
const DISPLAY: &str = "/svc/display";
const MARKS: &str = "/admin/display/marks";

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The status of a bare reply header.
fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// Opens `/svc/display`, waiting as long as it takes (`dispd` may be starting again).
fn display(log: Handle, view: Handle) -> Handle {
    let mut said = false;
    loop {
        match ns::open_wait(view, DISPLAY, 0, deadline_after(WAIT_NS)) {
            Ok((conn, _)) => return conn,
            Err(s) => {
                if !said {
                    said = true;
                    let _ = debug_format(log, format_args!("no {DISPLAY} yet: {}", StatusName(s)));
                }
                // `open_wait` waits only on `NOT_FOUND` and `UNAVAILABLE`: never spin.
                std::thread::sleep(std::time::Duration::from_millis(RETRY_MS));
            }
        }
    }
}

/// Instance 3's checks (invariant D8): `Err` says what was wrong.
fn marks_refused(view: Handle, conn: Handle) -> Result<(), String> {
    let mut request = [0u8; 64];
    let len = SetMark {
        ticket: [0; 16],
        mark: MARK_LOGIN,
    }
    .encode(&mut request)
    .map_err(|s| format!("SetMark: {}", StatusName(s)))?;
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        &mut request[..len],
        &[],
        &mut reply,
        &mut [],
        deadline_after(WAIT_NS),
    )
    .map_err(|e| format!("SetMark on {DISPLAY}: {e:?}"))?;
    let status = status_of(&reply[..(info.bytes as usize).min(reply.len())]);
    if status != from_error(Error::AccessDenied) {
        return Err(format!(
            "SetMark on {DISPLAY} answered {}",
            StatusName(status)
        ));
    }
    match ns::open(view, MARKS, 0, deadline_after(WAIT_NS)) {
        Err(s) if s == NOT_FOUND => Ok(()),
        Err(s) => Err(format!("{MARKS}: {}", StatusName(s))),
        Ok((marks, _)) => {
            close(&[marks]);
            Err(format!("{MARKS} opened"))
        }
    }
}

/// A screen this program attached: its geometry and its mapped pixels.
struct Screen {
    attached: Attached,
    vmo: Handle,
    addr: u64,
    bytes: u64,
}

impl Screen {
    /// Attaches `conn` as screen `n` and maps its object.
    fn attach(conn: Handle, n: u8) -> Result<Screen, String> {
        let mut request = [0u8; 32];
        let len = Attach { screen: n }
            .encode(&mut request)
            .map_err(|s| format!("Attach: {}", StatusName(s)))?;
        let mut reply = [0u8; 128];
        let mut handles = [Handle(0); 1];
        let info = call(
            conn,
            &mut request[..len],
            &[],
            &mut reply,
            &mut handles,
            deadline_after(WAIT_NS),
        )
        .map_err(|e| format!("Attach: {e:?}"))?;
        let reply = &reply[..(info.bytes as usize).min(reply.len())];
        let got = (info.handles as usize).min(handles.len());
        let attached = match Attached::decode(reply) {
            Ok(a) if got == 1 => a,
            Ok(_) => return Err("Attach: no pixel object".into()),
            Err(_) => {
                close(&handles[..got]);
                return Err(format!("Attach: {}", StatusName(status_of(reply))));
            }
        };
        let vmo = handles[0];
        let bytes = u64::from(attached.stride) * u64::from(attached.height) * 4;
        let addr = vm::map_anywhere(vmo, bytes, MAP_WRITE).map_err(|e| {
            close(&[vmo]);
            format!("map: {e:?}")
        })?;
        Ok(Screen {
            attached,
            vmo,
            addr,
            bytes,
        })
    }

    /// Draws screen `n`'s picture: its colour, with a lighter diagonal pattern.
    fn draw(&mut self, n: u8) {
        let a = &self.attached;
        let (r, g, b) = [
            (0x8A, 0x3A, 0x2E),
            (0x37, 0x5D, 0x28),
            (0x6B, 0x4F, 0x10),
            (0x2E, 0x4A, 0x7A),
            (0x5E, 0x34, 0x6E),
        ][usize::from(n.clamp(1, 5) - 1)];
        let pixel =
            |r: u32, g: u32, b: u32| r << a.red_shift | g << a.green_shift | b << a.blue_shift;
        let stride = a.stride as usize;
        // SAFETY: `addr` maps `bytes` = `stride · height · 4` writable bytes until `drop`, and
        // nothing else in this program refers to them.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(addr_mut(self.addr), (self.bytes / 4) as usize)
        };
        for (y, row) in pixels.chunks_mut(stride).enumerate() {
            for (x, p) in row.iter_mut().enumerate() {
                let light = u32::from((x + y) % 16 == 0) * 0x30;
                *p = pixel(r + light, g + light, b + light);
            }
        }
    }

    /// The whole screen.
    fn whole(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.attached.width,
            h: self.attached.height,
        }
    }
}

fn addr_mut(addr: u64) -> *mut u32 {
    addr as usize as *mut u32
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = vm::unmap(self.addr, self.bytes);
        close(&[self.vmo]);
    }
}

/// Sends a whole-screen `Damage`.
fn damage(conn: Handle, screen: &Screen) -> Result<(), Error> {
    let mut buf = [0u8; 64];
    let len = Damage {
        rects: vec![screen.whole()],
    }
    .encode(&mut buf)
    .map_err(|_| Error::Invalid)?;
    channel_write(conn, &buf[..len], &[])
}

/// Serves screen `n` on `conn` until the connection closes.
fn serve(log: Handle, conn: Handle, n: u8) -> Result<(), String> {
    let mut screen = Screen::attach(conn, n)?;
    screen.draw(n);
    damage(conn, &screen).map_err(|e| format!("Damage: {e:?}"))?;
    let _ = debug_format(log, format_args!("attached {n}"));
    // Whether a `Damage` waits for its `Shown`, and whether a `Front` came meanwhile.
    let mut waiting = true;
    let mut front = false;
    let mut buf = vec![0u8; 4096];
    let mut handles = [Handle(0); 8];
    loop {
        let mut info = MsgInfo::default();
        match channel_read(conn, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(handles.len())]);
                let Ok(header) = Header::decode(&buf[..(info.bytes as usize).min(buf.len())])
                else {
                    continue;
                };
                // `Back` and `Input` change nothing here.
                match header.ordinal {
                    SHOWN => waiting = false,
                    FRONT => front = true,
                    _ => {}
                }
                if front && !waiting {
                    front = false;
                    screen.draw(n);
                    damage(conn, &screen).map_err(|e| format!("Damage: {e:?}"))?;
                    waiting = true;
                }
            }
            Err(Error::ShouldWait) => {
                let _ = wait_one(conn, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER);
            }
            Err(_) => return Ok(()),
        }
    }
}

fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let n = std::env::args()
        .nth(1)
        .and_then(|a| a.parse::<u8>().ok())
        .filter(|n| (1..=5).contains(n));
    let (Some(n), Some(view)) = (n, boot.take("ns")) else {
        let _ = debug_format(log, format_args!("usage: screentest 1-5, with an ns"));
        return ExitCode::from(1);
    };
    if n == 3 {
        let conn = display(log, view);
        let checked = marks_refused(view, conn);
        close(&[conn]);
        if let Err(why) = checked {
            let _ = debug_format(log, format_args!("mark check FAILED: {why}"));
            return ExitCode::from(2);
        }
        let _ = debug_format(log, format_args!("mark refused"));
    }
    loop {
        let conn = display(log, view);
        let served = serve(log, conn, n);
        close(&[conn]);
        match served {
            Ok(()) => {
                let _ = debug_format(log, format_args!("{DISPLAY} closed; attaching again"));
            }
            Err(why) => {
                let _ = debug_format(log, format_args!("{why}"));
                return ExitCode::from(3);
            }
        }
    }
}
