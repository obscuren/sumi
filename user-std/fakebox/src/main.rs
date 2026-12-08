//! `fakebox`, a test program of the login boot (plan 7d Task 5; spec §21 "a fake box drawn by
//! a borrower vanishes on Ctrl+Alt+Backspace while `dispd`'s stays"). `sessiontest run` starts
//! it as a job in front, with its job connection as `tty` and the job as `job`.
//!
//! It borrows the screen (640×400, scaled), paints the terminal's background and, centred, a
//! box like `dispd`'s admin box (`dispd::adminbox`, the same lines), presents it and answers
//! `fakebox shown`. Then:
//!
//! - `fakebox`: waits until the borrow ends (Ctrl+Alt+Backspace takes the screen back), then
//!   answers `fakebox gone` and exits;
//! - `fakebox sudo <program> [args…]`: starts `/boot/bin/sudo` with them (with its `job`, a
//!   `tty`, which it no longer needs once it holds the borrow's control channel, and its
//!   streams), waits for it and exits with its code.
//!
//! Answers go to `/tmp/sessiontest.<user>.out` (the login boot's `checker` logs them); anything
//! that goes wrong is answered `FAILED: fakebox: …`.
//!
//! Exit codes: 0 done (or `sudo`'s code); 1 no `tty` or `job`; 2 the borrow failed.

#![feature(sumi_ext)]

use std::fs::OpenOptions;
use std::io::Write;
use std::os::sumi::handle::{FromRawHandle, IntoRawHandle, OwnedHandle};
use std::os::sumi::process::CommandExt;
use std::os::sumi::startup;
use std::process::{Command, ExitCode};

use dispd::adminbox;
use dispd::state::BoxView;
use sumi_abi::MSG_MAX_HANDLES;
use sumi_blit::Format;
use sumi_glyphs::{GlyphCache, fill};
use sumi_proto::header::Header;
use sumi_proto::screen::{self, ASPECT_SQUARE, FORMAT_32, PRESENTED, Present};
use sumi_proto::term;
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, call,
    channel_read, channel_write, deadline_after, quota_create, vm, wait_one,
};
use sumi_style::{FONT_MONO_PX, TERM_BG};

const SECOND: u64 = 1_000_000_000;
/// The picture: a third of 1920×1200 each way.
const WIDTH: u32 = 640;
const HEIGHT: u32 = 400;
/// Two 640×400 32-bit buffers (250 pages each), and a little room.
const QUOTA_PAGES: u64 = 520;
/// The borrowed buffers' pixels: `0x00RRGGBB`.
const FORMAT: Format = Format {
    red_shift: 16,
    green_shift: 8,
    blue_shift: 0,
};

/// Answers `line` in the session's out file.
fn answer(line: &str) {
    let user = std::env::var("USER").unwrap_or_else(|_| "nobody".into());
    if let Ok(mut f) = OpenOptions::new()
        .append(true)
        .open(format!("/tmp/sessiontest.{user}.out"))
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Borrows the screen through `tty`: the control channel and buffer A, mapped.
fn borrow(tty: Handle) -> Result<(Handle, &'static mut [u32], usize), String> {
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
    let pixels = u64::from(b.stride) * u64::from(b.height);
    let addr =
        vm::map_anywhere(handles[0], pixels * 4, MAP_WRITE).map_err(|e| format!("map: {e:?}"))?;
    // SAFETY: `addr` maps `pixels · 4` writable bytes for the rest of the process (never
    // unmapped), and nothing else in this process refers to them. `dispd` only reads them, by
    // a kernel copy.
    let buffer =
        unsafe { std::slice::from_raw_parts_mut(addr as usize as *mut u32, pixels as usize) };
    Ok((handles[3], buffer, b.stride as usize))
}

/// Paints the background and the box into `buffer` and presents it: `Ok` once `PRESENTED`.
fn show(control: Handle, buffer: &mut [u32], stride: usize) -> Result<(), String> {
    let bg = FORMAT.pixel(TERM_BG.0, TERM_BG.1, TERM_BG.2);
    fill(buffer, stride, 0, 0, WIDTH, HEIGHT, bg);
    let mut cache = GlyphCache::new(dispd::status::FONT, FONT_MONO_PX, FORMAT);
    let view = BoxView {
        program: "session 4",
        user: "test",
        action: "restart the driver i8042",
        typed: 0,
    };
    adminbox::draw(&view, &mut cache, buffer, stride, WIDTH, HEIGHT);
    let mut msg = [0u8; 64];
    let len = Present {
        buffer: 0,
        rects: Vec::new(),
    }
    .encode(&mut msg)
    .map_err(|s| format!("Present: {}", StatusName(s)))?;
    channel_write(control, &msg[..len], &[]).map_err(|e| format!("Present: {e:?}"))?;
    match next(control)? {
        true => Ok(()),
        false => Err("the borrow ended before PRESENTED".into()),
    }
}

/// Waits for `PRESENTED` (`true`) or the borrow's end (`false`).
fn next(control: Handle) -> Result<bool, String> {
    let mut buf = [0u8; 256];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    loop {
        let mut info = MsgInfo::default();
        match channel_read(control, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                let msg = &buf[..(info.bytes as usize).min(buf.len())];
                if Header::decode(msg).map(|h| h.ordinal) == Ok(PRESENTED) {
                    return Ok(true);
                }
            }
            Err(Error::ShouldWait) => {
                wait_one(control, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                    .map_err(|e| format!("control: {e:?}"))?;
            }
            Err(Error::PeerClosed) => return Ok(false),
            Err(e) => return Err(format!("control: {e:?}")),
        }
    }
}

/// Starts `sudo` with `args` and waits for it: its exit code. `tty` goes to `sudo` (a job
/// connection has no right to be duplicated); the borrow goes on through its control channel.
fn sudo(tty: Handle, args: &[String]) -> Result<u8, String> {
    // SAFETY: `tty` is this process's handle, and nothing here uses it after this: the
    // command takes it.
    let tty = unsafe { OwnedHandle::from_raw_handle(tty.0) };
    let job = startup::take("job").ok_or("no job handle")?;
    let status = Command::new("/boot/bin/sudo")
        .args(args)
        .handle("job", job)
        .handle("tty", tty)
        .status()
        .map_err(|e| format!("sudo: {e}"))?;
    Ok(status.code().map_or(130, |c| c.clamp(0, 255) as u8))
}

fn run(tty: Handle, args: &[String]) -> Result<u8, String> {
    let (control, buffer, stride) = borrow(tty)?;
    show(control, buffer, stride)?;
    answer("fakebox shown");
    match args {
        [first, rest @ ..] if first == "sudo" => sudo(tty, rest),
        _ => {
            while next(control)? {}
            answer("fakebox gone");
            Ok(0)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(tty) = startup::take("tty").map(|h| Handle(h.into_raw_handle())) else {
        answer("FAILED: fakebox: no tty");
        return ExitCode::from(1);
    };
    match run(tty, &args) {
        Ok(code) => ExitCode::from(code),
        Err(why) => {
            answer(&format!("FAILED: fakebox: {why}"));
            ExitCode::from(2)
        }
    }
}
