//! The consoles boot's borrower (plan 7c Task 7; ruling H8). `termtest` starts it as console
//! 3's job in front, with its job connection as `tty`, and one argument:
//!
//! - `present`: borrows 320×200, 32-bit, square pixels (`BORROW` on `tty`, with a quota of its
//!   own job that pays for the two buffers), then draws a pattern into one buffer, presents
//!   it whole, waits for `PRESENTED`, waits 30 ms and does the same with the other buffer,
//!   and so on. It logs `presenting` after the first `PRESENTED`, `lost` and `regained` when
//!   told so, and `borrow ended` when the control channel closes (the screen was taken back),
//!   and then exits.
//! - `sample`: animate four full frames, then keep presenting the same pattern so a
//!   screenshot read across scanlines under load can be checked against one frame.
//! - `crash`: borrows and presents twice like `present`, then writes half a frame and crashes
//!   (a write through a null pointer): `dispd` sees the borrow's channels close and shows the
//!   console again (invariant D11).
//! - `stuck`: borrows, logs `stuck`, and spins without presenting or reading anything, until
//!   it is killed (Review Focus 4: the user can still switch away and take the screen back).
//!
//! It logs through the system log (`log::write`), tagged `borrowtest`; anything that goes
//! wrong is logged as `FAILED: …` (a fail-on line of the consoles boot).
//!
//! Exit codes: 0 the borrow ended; 1 no `tty` or a bad argument; 2 the borrow failed.

#![feature(sumi_ext)]

use std::os::sumi::log;
use std::process::ExitCode;
use std::time::Duration;

use sumi_abi::{LOG_INFO, MSG_MAX_HANDLES};
use sumi_proto::header::Header;
use sumi_proto::screen::{self, ASPECT_SQUARE, FORMAT_32, LOST, PRESENTED, Present, REGAINED};
use sumi_proto::term;
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap,
    call, channel_read, channel_write, deadline_after, quota_create, vm, wait_one,
};

const SECOND: u64 = 1_000_000_000;
/// The picture.
const WIDTH: u32 = 320;
const HEIGHT: u32 = 200;
/// The pages the quota allows: two 320×200 32-bit buffers (63 pages each), and a little room.
const QUOTA_PAGES: u64 = 128;
/// The wait between frames.
const FRAME_GAP: Duration = Duration::from_millis(30);

fn say(text: &str) {
    // The Fude acceptance run deliberately has no system log handle.
    // Report only fixed protocol milestones into its private directory.
    if log::write(LOG_INFO, text).is_err()
        && matches!(
            text,
            "presenting" | "lost" | "regained" | "stuck" | "crashing mid-frame"
        )
    {
        let _ = std::fs::write(format!("/tmp/borrow-{text}"), b"ok");
    }
}

/// What the borrow gave.
struct Borrow {
    control: Handle,
    /// The two buffers, mapped writable: `stride` pixels a row.
    buffers: [&'static mut [u32]; 2],
    stride: usize,
}

/// `BORROW` on `tty`, and the buffers mapped: `Err` says why not.
fn borrow(tty: Handle) -> Result<Borrow, String> {
    let quota = quota_create(QUOTA_PAGES).map_err(|e| format!("quota: {e:?}"))?;
    let mut request = [0u8; 64];
    let len = term::Borrow(screen::Borrow {
        width: WIDTH,
        height: HEIGHT,
        format: FORMAT_32,
        aspect: ASPECT_SQUARE,
    })
    .encode(&mut request)
    .map_err(|s| format!("Borrow: {}", StatusName(s)))?;
    let mut reply = [0u8; 128];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        tty,
        &mut request[..len],
        &[quota],
        &mut reply,
        &mut handles,
        deadline_after(10 * SECOND),
    )
    .map_err(|e| format!("Borrow: {e:?}"))?;
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    let got = (info.handles as usize).min(handles.len());
    let b = match term::Borrowed::decode(reply) {
        Ok(b) if got == 4 => b.0,
        Ok(_) => return Err(format!("Borrow: {got} handles, not 4")),
        Err(_) => {
            let status = Header::decode(reply).map_or_else(|s| s, |h| h.status);
            return Err(format!("Borrow: {}", StatusName(status)));
        }
    };
    if (b.width, b.height) != (WIDTH, HEIGHT) {
        return Err(format!("Borrow: a picture of {}x{}", b.width, b.height));
    }
    let pixels = u64::from(b.stride) * u64::from(b.height);
    let map = |vmo: Handle| -> Result<&'static mut [u32], String> {
        let addr =
            vm::map_anywhere(vmo, pixels * 4, MAP_WRITE).map_err(|e| format!("map: {e:?}"))?;
        // SAFETY: `addr` maps `pixels · 4` writable bytes for the rest of the process (never
        // unmapped), and nothing else in this process refers to them. `dispd` only reads
        // them, by a kernel copy.
        Ok(unsafe { std::slice::from_raw_parts_mut(addr as usize as *mut u32, pixels as usize) })
    };
    let a = map(handles[0])?;
    let second = map(handles[1])?;
    Ok(Borrow {
        control: handles[3],
        buffers: [a, second],
        stride: b.stride as usize,
    })
}

/// A message on the control channel.
enum Control {
    Presented,
    /// The channel closed: the borrow is over.
    Ended,
}

impl Borrow {
    /// Draws frame `frame` into buffer `i`: every row, or the top `rows` of them.
    fn draw(&mut self, i: usize, frame: u32, rows: usize) {
        let stride = self.stride;
        for (y, row) in self.buffers[i].chunks_mut(stride).take(rows).enumerate() {
            for (x, p) in row.iter_mut().take(WIDTH as usize).enumerate() {
                let v = (x as u32 ^ y as u32).wrapping_add(frame * 4) & 0xFF;
                *p = 0x0020_0000 | (v << 8) | (255 - v);
            }
        }
    }

    /// `PRESENT` of buffer `i`, whole; `false` when the channel was already closed (the
    /// screen was taken back between two frames: the borrow is over, not failed).
    fn present(&self, i: usize) -> Result<bool, String> {
        let mut buf = [0u8; 64];
        let len = Present {
            buffer: i as u8,
            rects: Vec::new(),
        }
        .encode(&mut buf)
        .map_err(|s| format!("Present: {}", StatusName(s)))?;
        match channel_write(self.control, &buf[..len], &[]) {
            Ok(()) => Ok(true),
            Err(Error::PeerClosed) => Ok(false),
            Err(e) => Err(format!("Present: {e:?}")),
        }
    }

    /// Waits for `PRESENTED` or the end, logging `lost` and `regained` meanwhile.
    fn next(&self) -> Result<Control, String> {
        let mut buf = [0u8; 256];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        loop {
            let mut info = MsgInfo::default();
            match channel_read(self.control, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    let msg = &buf[..(info.bytes as usize).min(buf.len())];
                    match Header::decode(msg).map(|h| h.ordinal) {
                        Ok(PRESENTED) => return Ok(Control::Presented),
                        Ok(LOST) => say("lost"),
                        Ok(REGAINED) => say("regained"),
                        _ => {}
                    }
                }
                Err(Error::ShouldWait) => {
                    wait_one(self.control, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                        .map_err(|e| format!("control: {e:?}"))?;
                }
                Err(Error::PeerClosed) => return Ok(Control::Ended),
                Err(e) => return Err(format!("control: {e:?}")),
            }
        }
    }
}

/// Presents frames, `frames` of them (`None`: until the borrow ends); whether it ended.
fn frames(
    b: &mut Borrow,
    frames: Option<u32>,
    log_first: bool,
    sample: bool,
) -> Result<bool, String> {
    let mut frame = 0u32;
    while frames.is_none_or(|n| frame < n) {
        let i = (frame % 2) as usize;
        b.draw(
            i,
            if sample { frame.min(3) } else { frame },
            HEIGHT as usize,
        );
        if !b.present(i)? {
            return Ok(true);
        }
        match b.next()? {
            Control::Presented => {}
            Control::Ended => return Ok(true),
        }
        if frame == if sample { 3 } else { 0 } && log_first {
            say("presenting");
        }
        frame = frame.wrapping_add(1);
        std::thread::sleep(FRAME_GAP);
    }
    Ok(false)
}

fn run(mode: &str, tty: Handle) -> Result<(), String> {
    let mut b = borrow(tty)?;
    match mode {
        "present" | "sample" => {
            frames(&mut b, None, true, mode == "sample")?;
            say("borrow ended");
            Ok(())
        }
        "crash" => {
            if frames(&mut b, Some(2), false, false)? {
                return Err("the borrow ended before the crash".into());
            }
            // Half of the next frame, then the crash.
            b.draw(0, 2, HEIGHT as usize / 2);
            say("crashing mid-frame");
            // SAFETY: none: this faults, on purpose; the kernel ends the process.
            unsafe {
                #[cfg(target_arch = "aarch64")]
                std::arch::asm!("str wzr, [{p}]", p = in(reg) 0usize, options(nostack));
                #[cfg(target_arch = "x86_64")]
                std::arch::asm!("mov dword ptr [{p}], 0", p = in(reg) 0usize, options(nostack));
            }
            unreachable!("a write to address 0 faults")
        }
        _ => {
            say("stuck");
            loop {
                std::hint::spin_loop();
            }
        }
    }
}

/// Exercise the shell's ordinary direct path without using a fixture
/// endpoint, bundle identity or special access.
fn direct(name: &str) -> Result<(), sumi_proto::Status> {
    use sumi_window::{Event, Window};
    // The sibling fixture waits for two visible frames. Keep one strip
    // of each exposed regardless of which child maps first.
    let (width, height) = match name {
        "left" => (352, 200),
        "right" => (320, 232),
        _ => (320, 200),
    };
    let mut window = Window::direct("Direct child", width, height)?;
    use sumi_proto::{UNAVAILABLE, window::desktop::*};
    if window.role(PANEL, 0, 0) != Err(UNAVAILABLE)
        || window.role(BACKGROUND, 0, 0) != Err(UNAVAILABLE)
        || window.observe(LIST, GEOMETRY | TITLES, 0, 0) != Err(UNAVAILABLE)
        || [
            "/admin/display/desktop",
            "/admin/display/consent",
            "/admin/window/admission",
            "/dev/fb0",
        ]
        .iter()
        .any(|path| std::fs::metadata(path).is_ok())
        || Window::direct("Replay", 320, 200).is_ok()
        || [
            "application",
            "app-issuer",
            "apps",
            "direct-issuer",
            "exchange",
            "window",
            "bar",
            "admission",
            "session-control",
        ]
        .iter()
        .any(|key| bootstrap().take(key).is_some())
    {
        return Err(sumi_proto::BAD_MESSAGE);
    }
    let mut serial = None;
    let mut painted = false;
    loop {
        match window.wait()? {
            Event::Configure(c) => {
                serial = Some(c.serial);
                painted = false;
            }
            Event::FrameDone(_) if !painted => {
                painted = true;
                std::fs::write(format!("/tmp/{name}-shown"), b"ok")
                    .map_err(|_| sumi_proto::BAD_MESSAGE)?;
            }
            Event::Close => {
                window.destroy()?;
                std::fs::write(format!("/tmp/{name}-closed"), b"ok")
                    .map_err(|_| sumi_proto::BAD_MESSAGE)?;
                return Ok(());
            }
            _ => {}
        }
        if let Some(s) = serial
            && window.prepare_single(s)?
            && let Some(mut f) = window.frame()
        {
            f.pixels().fill(if name == "right" {
                0x006a404a
            } else {
                0x00304b61
            });
            // A refused picture stays owed until the next event.
            if f.offer()?.is_some() {
                serial = None;
            }
        }
    }
}
fn main() -> ExitCode {
    let mode = std::env::args().nth(1).unwrap_or_default();
    if matches!(mode.as_str(), "window" | "left" | "right") {
        return if direct(&mode).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if mode == "view" {
        let mut b = bootstrap();
        let private = [
            "application",
            "app-issuer",
            "apps",
            "direct-issuer",
            "window",
            "editor-draft",
            "exchange",
            "shell-job",
            "session-control",
            "bar",
            "launcher",
            "debug_log",
            "admission",
            "outgoing",
        ];
        if private.iter().all(|name| b.take(name).is_none())
            && b.take("tty").is_some()
            && [
                "/admin",
                "/boot",
                "/var/private",
                "/dev",
                "/applications",
                "/etc/services.conf",
            ]
            .iter()
            .all(|p| std::fs::metadata(p).is_err())
            && std::fs::read("/etc/console.conf").is_ok()
            && std::fs::metadata("/bin/fude").is_ok()
            && std::fs::write("/etc/forbidden", b"no").is_err()
            && std::fs::write("/tmp/checked", b"ok").is_ok()
        {
            return ExitCode::SUCCESS;
        }
        return ExitCode::FAILURE;
    }
    if !matches!(mode.as_str(), "present" | "sample" | "crash" | "stuck") {
        say(&format!(
            "FAILED: usage: borrowtest present|sample|crash|stuck, not {mode:?}"
        ));
        return ExitCode::from(1);
    }
    let Some(tty) = bootstrap().take("tty") else {
        say("FAILED: no tty");
        return ExitCode::from(1);
    };
    match run(&mode, tty) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            say(&format!("FAILED: {why}"));
            ExitCode::from(2)
        }
    }
}
