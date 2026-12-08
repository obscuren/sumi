//! The program: system calls around the library (see `main.rs`).

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use dispd::copy::{self, Image};
use dispd::outbox::{Delivered, Outbox, Unsent};
use dispd::settings;
use dispd::state::{Action, BorrowIds, Event, Geometry, State};
use dispd::status;
use sumi_abi::MSG_MAX_HANDLES;
use sumi_blit::Format;
use sumi_config::console::Settings;
use sumi_glyphs::GlyphCache;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::input::Events;
use sumi_proto::screen::{
    self, ATTACH, Attach, Attached, BORROW, Back, Borrowed, DAMAGE, Damage, FORMAT_8, Front, Input,
    Lost, PRESENT, Present, Presented, Regained, SET_MARK, SET_PALETTE, SET_USER, SetMark,
    SetPalette, SetUser, Shown, TAKE_BACK, TakeBack, Ticket, UNSEEN, Unseen,
};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, OK, Status, UNSUPPORTED, dir, from_error, kind};
use sumi_rt::serve::{Handler, KEY_BASE, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, FramebufferInfo, Handle, MAP_WRITE, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE,
    SIG_SIGNALED, WAIT_FOREVER, bootstrap, channel_create, channel_read, channel_write, clock_get,
    deadline_after, debug_format, debug_write, framebuffer_claim, handle_close, handle_duplicate,
    ns, port_create, port_wait, random_get, rights, timer_create, timer_set, vm, vmo_create,
    vmo_create_charged, vmo_read, wait_async, wait_one,
};
use sumi_style::{ANSI, BAR_HEIGHT_PX, FONT_MONO_PX, Rgb, TERM_BG};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// The work thread's stack (ruling H25).
const STACK: usize = 1 << 20;
/// How long a claim may find the screen `Busy` (the last `dispd`'s claim still ending).
pub const CLAIM_NS: u64 = 5 * SECOND;
/// How long each device may take to appear.
const OPEN_NS: u64 = 10 * SECOND;
/// How long one open of a device that went away may take.
const REOPEN_NS: u64 = SECOND;
/// The wait before a lost device is tried again.
const RETRY_NS: u64 = SECOND;
/// The wait before events a screen is owed are written again (its channel was full).
const RESEND_NS: u64 = 20 * MS;
/// The most packets taken after the first before the state's actions are carried out.
const DRAIN: usize = 64;
/// The most input messages read from a device per packet.
const READS_PER_WAKE: usize = 64;
/// The status row's height.
const BAR: u32 = BAR_HEIGHT_PX as u32;
/// Port keys (the server's are from `serve::KEY_BASE`).
const KEY_KBD: u64 = 1;
const KEY_MOUSE: u64 = 2;
const KEY_MINUTE: u64 = 3;
const KEY_RETRY: u64 = 4;
const KEY_RESEND: u64 = 5;
/// A borrow's channels: its control channel's key is `BORROW_KEYS + 2·k`, its input
/// channel's the next (below the server's keys).
const BORROW_KEYS: u64 = 1 << 40;
/// The most bytes of a borrowed buffer read at once to copy it (whole rows, at least one).
const PRESENT_READ: usize = 256 << 10;
/// The node the marks connection is opened through (`marks:/admin/display/marks`).
const MARKS_NODE: &str = "marks";

pub fn main() -> ExitCode {
    let worker = std::thread::Builder::new()
        .name("dispd".into())
        .stack_size(STACK)
        .spawn(run);
    match worker.map(|w| w.join()) {
        Ok(Ok(code)) => ExitCode::from(code),
        _ => ExitCode::from(5),
    }
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The pixel of `c` in `format`.
fn pixel(format: Format, c: Rgb) -> u32 {
    format.pixel(c.0, c.1, c.2)
}

/// What a connection is, by how it was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    /// `/svc/display`.
    Screen,
    /// The `marks` node: only an open of `""` on it.
    MarksNode,
    /// `/admin/display/marks`.
    Marks,
}

/// A screen's pixel object: the handle `dispd` keeps and its read-only mapping.
struct Pixels {
    vmo: Handle,
    addr: u64,
    bytes: u64,
}

impl Pixels {
    fn image(&self, width: u32, height: u32) -> Image<'_> {
        // SAFETY: `addr` maps `bytes` ≥ `width · height · 4` bytes for as long as `self` lives
        // (unmapped only in `drop`), and `dispd` never writes through it. The buffer's console maps
        // the same memory and may write it while this shared slice lives: a cross-process race the
        // Rust model cannot express, accepted because `u32` has no invalid values, so the worst it
        // gives is a torn picture, and by the drawing rule (plan 7c Review Focus 2) the console
        // does not draw between a `Present` and its `Shown`, which is when `dispd` copies.
        let pixels =
            unsafe { std::slice::from_raw_parts(addr_ptr(self.addr), (width * height) as usize) };
        Image {
            pixels,
            stride: width as usize,
        }
    }
}

fn addr_ptr(addr: u64) -> *const u32 {
    addr as usize as *const u32
}

impl Drop for Pixels {
    fn drop(&mut self) {
        let _ = vm::unmap(self.addr, self.bytes);
        close(&[self.vmo]);
    }
}

/// A borrow as `dispd` holds it (spec §9.4): its ends of the two channels and its two buffers,
/// charged to the borrower's job through the quota it gave (so nothing of it is `dispd`'s to
/// pay for, and it is all freed when the borrower is gone and `dispd` lets go). `dispd` never
/// maps the buffers: the program writes them while it may read them, so each present is a
/// kernel copy (`vmo_read`) into `dispd`'s own memory, then scaled from there.
struct BorrowIo {
    screen: u8,
    control: Handle,
    input: Handle,
    buffers: [Handle; 2],
    /// `FORMAT_32` or `FORMAT_8`.
    format: u8,
    geometry: Geometry,
    /// An 8-bit picture's palette (`SET_PALETTE`; a grey ramp at first).
    palette: Box<[u32; 256]>,
    /// Whether a failed read was logged (once a borrow).
    read_failed: bool,
}

impl BorrowIo {
    fn bytes_per_pixel(&self) -> usize {
        if self.format == FORMAT_8 { 1 } else { 4 }
    }
}

impl Drop for BorrowIo {
    fn drop(&mut self) {
        close(&[self.control, self.input]);
        close(&self.buffers);
    }
}

/// A device `dispd` reads.
struct Device {
    path: &'static str,
    name: &'static str,
    key: u64,
    conn: Option<Handle>,
    /// When it is tried again (no connection).
    retry_at: Option<u64>,
    /// A failed open was logged in this outage (once per device per outage, T4-M5).
    failure_said: bool,
}

/// Everything the loop works on.
struct Display {
    log: Handle,
    view: Handle,
    port: Handle,
    /// The framebuffer, mapped for life.
    fb: &'static mut [u32],
    info: FramebufferInfo,
    format: Format,
    /// The screen area: the framebuffer's width, its height less the row.
    width: u32,
    height: u32,
    state: State,
    settings: Settings,
    cache: GlyphCache,
    access: BTreeMap<u64, Access>,
    pixels: BTreeMap<u8, Pixels>,
    devices: [Device; 2],
    /// The wall clock: Unix seconds at the monotonic time `mono_ns`.
    wall_s: i64,
    mono_ns: u64,
    minute: Handle,
    retry: Handle,
    retry_watched: bool,
    /// The events screens are owed (their channels were full), and the timer that writes
    /// them again while any are.
    outbox: Outbox,
    resend: Handle,
    resend_armed: bool,
    buf: Vec<u8>,
    /// The borrows, by their control channel's key, and the next borrow's number.
    borrows: BTreeMap<u64, BorrowIo>,
    borrow_seq: u64,
    /// Where a presented buffer's rows are read to.
    scratch: Vec<u32>,
}

impl Display {
    fn say(&self, args: std::fmt::Arguments<'_>) {
        let _ = debug_format(self.log, args);
    }

    /// Unix seconds now.
    fn now_s(&self) -> i64 {
        let since = clock_get().saturating_sub(self.mono_ns) / SECOND;
        self.wall_s.saturating_add(since as i64)
    }

    /// Arms the minute timer for the next minute of the wall clock.
    fn arm_minute(&self) {
        let into = self.now_s().rem_euclid(60) as u64;
        let at = deadline_after((60 - into) * SECOND);
        let armed = timer_set(self.minute, at)
            .and_then(|()| wait_async(self.minute, SIG_SIGNALED, self.port, KEY_MINUTE));
        if let Err(e) = armed {
            self.say(format_args!("minute timer: {e:?}"));
        }
    }

    /// Draws the status row (not while the screen in front is borrowed: it is hidden).
    fn row(&mut self) {
        if self.state.row_hidden() {
            return;
        }
        let clock = status::clock(self.now_s(), self.settings.timezone.offset_minutes);
        let row = status::row(&self.state, &self.settings.hostname, &clock);
        let stride = self.info.stride as usize;
        status::draw(
            &row,
            &mut self.cache,
            self.fb,
            stride,
            self.info.width,
            self.height,
        );
    }

    /// Fills the screen area with the terminal background.
    fn clear(&mut self) {
        let (stride, w) = (self.info.stride as usize, self.width as usize);
        let bg = pixel(self.format, TERM_BG);
        for row in self.fb.chunks_mut(stride).take(self.height as usize) {
            row[..w].fill(bg);
        }
    }

    /// Watches device `i`, or tries it again later.
    fn watch(&mut self, i: usize) {
        let dev = &mut self.devices[i];
        let Some(conn) = dev.conn else { return };
        if let Err(e) = wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, dev.key) {
            let name = dev.name;
            close(&[conn]);
            dev.conn = None;
            self.say(format_args!("cannot watch the {name}: {e:?}"));
            self.later(i);
        }
    }

    /// Tries device `i` again after [`RETRY_NS`].
    fn later(&mut self, i: usize) {
        self.devices[i].retry_at = Some(deadline_after(RETRY_NS));
        let at = self.devices.iter().filter_map(|d| d.retry_at).min();
        let Some(at) = at else { return };
        let armed = timer_set(self.retry, at).and_then(|()| {
            if !self.retry_watched {
                wait_async(self.retry, SIG_SIGNALED, self.port, KEY_RETRY)?;
                self.retry_watched = true;
            }
            Ok(())
        });
        if let Err(e) = armed {
            self.say(format_args!("retry timer: {e:?}"));
        }
    }

    /// The retry timer fired: opens each device whose time has come.
    fn retry(&mut self) {
        self.retry_watched = false;
        let now = clock_get();
        for i in 0..self.devices.len() {
            let dev = &mut self.devices[i];
            if dev.conn.is_some() || dev.retry_at.is_none_or(|at| at > now) {
                continue;
            }
            dev.retry_at = None;
            match ns::open(self.view, dev.path, 0, deadline_after(REOPEN_NS)) {
                Ok((conn, _)) => {
                    dev.conn = Some(conn);
                    dev.failure_said = false;
                    let name = dev.name;
                    self.say(format_args!("{name} open again"));
                    self.watch(i);
                }
                Err(status) => {
                    // Said once an outage: its input is lost until the device opens (D7).
                    if !dev.failure_said {
                        dev.failure_said = true;
                        let (name, path) = (dev.name, dev.path);
                        self.say(format_args!(
                            "cannot open the {name} again ({path}: {}); trying again",
                            StatusName(status)
                        ));
                    }
                    self.later(i);
                }
            }
        }
    }

    /// Reads device `i`'s queued events into the state; watches it again, or, if its driver
    /// closed it, tries it again later.
    fn input(&mut self, i: usize) {
        let Some(conn) = self.devices[i].conn else {
            return;
        };
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut closed = false;
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut self.buf, &mut handles, &mut info) {
                Ok(()) => {
                    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                    let msg = &self.buf[..(info.bytes as usize).min(self.buf.len())];
                    if let Ok(events) = Events::decode(msg) {
                        for e in &events.events {
                            self.state.input(e);
                        }
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        if closed {
            close(&[conn]);
            self.devices[i].conn = None;
            let name = self.devices[i].name;
            self.say(format_args!("the {name} closed; opening it again"));
            self.later(i);
        } else {
            self.watch(i);
        }
    }

    /// Makes screen `n`'s pixel object for `conn` and attaches it: the reply.
    fn attach(&mut self, conn: u64, header: &Header, n: u8) -> Reply {
        let fail = |status| Reply::status(header, status);
        if !screen::valid_screen(n) {
            return fail(sumi_proto::BAD_MESSAGE);
        }
        let bytes = u64::from(self.width) * u64::from(self.height) * 4;
        let vmo = match vmo_create(bytes) {
            Ok(v) => v,
            Err(e) => return fail(from_error(e)),
        };
        let addr = match vm::map_anywhere(vmo, bytes, 0) {
            Ok(a) => a,
            Err(e) => {
                close(&[vmo]);
                return fail(from_error(e));
            }
        };
        let pixels = Pixels { vmo, addr, bytes };
        let give = rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER;
        let theirs = match handle_duplicate(vmo, give) {
            Ok(h) => h,
            Err(e) => return fail(from_error(e)),
        };
        let mut ticket: Ticket = [0; 16];
        if let Err(e) = random_get(&mut ticket) {
            close(&[theirs]);
            return fail(from_error(e));
        }
        let status = self.state.attach(conn, n, ticket);
        if status != OK {
            close(&[theirs]);
            return fail(status);
        }
        self.pixels.insert(n, pixels);
        let attached = Attached {
            width: self.width,
            height: self.height,
            stride: self.width,
            red_shift: self.format.red_shift,
            green_shift: self.format.green_shift,
            blue_shift: self.format.blue_shift,
            ticket,
        };
        let mut bytes = vec![0u8; 128];
        let encoded = attached
            .encode(&mut bytes)
            .and_then(|len| set_txid(&mut bytes, header.txid).map(|()| len));
        match encoded {
            Ok(len) => {
                bytes.truncate(len);
                Reply {
                    bytes,
                    handles: vec![theirs],
                }
            }
            Err(status) => {
                close(&[theirs]);
                self.detach(conn);
                fail(status)
            }
        }
    }

    /// The connection `conn` is gone, or never became a screen: its screen is free.
    fn detach(&mut self, conn: u64) {
        if let Some(n) = self.state.detach(conn) {
            self.pixels.remove(&n);
        }
    }

    /// A message on a screen connection.
    fn screen_request(&mut self, conn: u64, header: &Header, msg: &[u8]) -> Option<Reply> {
        let event = header.txid == 0;
        let status = match header.ordinal {
            ATTACH => match Attach::decode(msg) {
                Ok(a) => return Some(self.attach(conn, header, a.screen)),
                Err(status) => status,
            },
            DAMAGE => {
                if let Ok(d) = Damage::decode(msg) {
                    self.state.damage(conn, &d.rects);
                }
                return None;
            }
            UNSEEN => {
                if let Ok(u) = Unseen::decode(msg) {
                    self.state.unseen(conn, u.count);
                }
                return None;
            }
            // Marks come only from the marks connection (D8).
            SET_MARK | SET_USER => from_error(Error::AccessDenied),
            // The console ends its borrow (the job that borrowed ended).
            TAKE_BACK => {
                if TakeBack::decode(msg).is_ok() {
                    self.console_ends_borrow(conn);
                    OK
                } else {
                    BAD_MESSAGE
                }
            }
            // With its quota: [`Display::borrow`]; an event cannot be answered.
            BORROW => BAD_MESSAGE,
            _ => UNSUPPORTED,
        };
        (!event).then(|| Reply::status(header, status))
    }

    /// `BORROW` from the screen connection `conn`, with `handles` (its quota), which are
    /// closed: the reply.
    fn borrow(&mut self, conn: u64, header: &Header, msg: &[u8], handles: &[Handle]) -> Reply {
        let status = match handles {
            [quota] => match self.start_borrow(conn, header, msg, *quota) {
                Ok(reply) => {
                    close(handles);
                    return reply;
                }
                Err(status) => status,
            },
            _ => BAD_MESSAGE,
        };
        close(handles);
        Reply::status(header, status)
    }

    /// Makes the borrow's buffers (charged through `quota`) and channels, watches the
    /// channels and starts the borrow: the reply, with the program's handles.
    fn start_borrow(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        quota: Handle,
    ) -> Result<Reply, Status> {
        let req = screen::Borrow::decode(msg)?;
        let (n, geometry) = self.state.plan_borrow(conn, &req)?;
        let bpp: u64 = if req.format == FORMAT_8 { 1 } else { 4 };
        let bytes = u64::from(geometry.width) * u64::from(geometry.height) * bpp;
        // Everything made so far, closed on a failure.
        let mut made: Vec<Handle> = Vec::new();
        let result = (|| {
            let mut make = |r: Result<Handle, Error>| {
                let h = r.map_err(from_error)?;
                made.push(h);
                Ok::<Handle, Status>(h)
            };
            let a = make(vmo_create_charged(quota, bytes))?;
            let b = make(vmo_create_charged(quota, bytes))?;
            let give = rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER;
            let a_theirs = make(handle_duplicate(a, give))?;
            let b_theirs = make(handle_duplicate(b, give))?;
            let (control, control_theirs) = channel_create().map_err(from_error)?;
            made.extend([control, control_theirs]);
            let (input, input_theirs) = channel_create().map_err(from_error)?;
            made.extend([input, input_theirs]);
            Ok::<_, Status>((
                a,
                b,
                a_theirs,
                b_theirs,
                control,
                control_theirs,
                input,
                input_theirs,
            ))
        })();
        let (a, b, a_theirs, b_theirs, control, control_theirs, input, input_theirs) = match result
        {
            Ok(h) => h,
            Err(status) => {
                close(&made);
                return Err(status);
            }
        };
        let ids = BorrowIds {
            control: BORROW_KEYS + 2 * self.borrow_seq,
            input: BORROW_KEYS + 2 * self.borrow_seq + 1,
        };
        let borrowed = Borrowed {
            width: geometry.width,
            height: geometry.height,
            stride: geometry.width,
            scale_x: geometry.scale_x,
            scale_y: geometry.scale_y,
        };
        let mut out = vec![0u8; 64];
        let encoded = borrowed
            .encode(&mut out)
            .and_then(|len| set_txid(&mut out, header.txid).map(|()| len));
        let watched = wait_async(
            control,
            SIG_READABLE | SIG_PEER_CLOSED,
            self.port,
            ids.control,
        )
        .and_then(|()| wait_async(input, SIG_PEER_CLOSED, self.port, ids.input))
        .map_err(from_error);
        let len = match encoded.and_then(|len| watched.map(|()| len)) {
            Ok(len) => len,
            Err(status) => {
                close(&made);
                return Err(status);
            }
        };
        out.truncate(len);
        self.borrow_seq += 1;
        self.borrows.insert(
            ids.control,
            BorrowIo {
                screen: n,
                control,
                input,
                buffers: [a, b],
                format: req.format,
                geometry,
                palette: Box::new(copy::default_palette(self.format)),
                read_failed: false,
            },
        );
        self.state.start_borrow(n, ids, geometry);
        Ok(Reply {
            bytes: out,
            handles: vec![a_theirs, b_theirs, input_theirs, control_theirs],
        })
    }

    /// The control channel of the borrow `key` is readable or closed: `PRESENT` and
    /// `SET_PALETTE` are taken; a closed channel ends the borrow (D11).
    fn control(&mut self, key: u64) {
        let Some(control) = self.borrows.get(&key).map(|b| b.control) else {
            return;
        };
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut closed = false;
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(control, &mut self.buf, &mut handles, &mut info) {
                Ok(()) => {
                    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                    let msg = &self.buf[..(info.bytes as usize).min(self.buf.len())];
                    let Ok(header) = Header::decode(msg) else {
                        continue;
                    };
                    match header.ordinal {
                        PRESENT => {
                            if let Ok(p) = Present::decode(msg) {
                                self.state.present(key, p.buffer, &p.rects);
                            }
                        }
                        SET_PALETTE => {
                            if let Ok(p) = SetPalette::decode(msg)
                                && let Some(b) = self.borrows.get_mut(&key)
                            {
                                *b.palette = copy::palette(self.format, &p.rgb);
                            }
                        }
                        _ => {}
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        if !closed && wait_async(control, SIG_READABLE | SIG_PEER_CLOSED, self.port, key).is_err() {
            closed = true;
        }
        if closed {
            self.channel_closed(key);
        }
    }

    /// A channel of the borrow whose control channel is `control` closed: the borrow ends
    /// (D11). One the state no longer has is let go of here.
    fn channel_closed(&mut self, control: u64) {
        if !self.state.borrow_closed(control) && self.borrows.remove(&control).is_some() {
            self.outbox.forget(control);
            self.outbox.forget(control + 1);
        }
    }

    /// `TAKE_BACK` from the screen connection `conn`: the job that borrowed ended, or left
    /// the front (another job was set in front, or none). When it was the program ending, its
    /// channels have closed by now too (the console heard of the job's end through another of
    /// its handles closing): the borrow ends for that reason, as it would have without the
    /// console's word (D11), and is logged so. Otherwise the console ended it.
    fn console_ends_borrow(&mut self, conn: u64) {
        let n = self.state.screen_of(conn);
        let closed = self
            .borrows
            .iter()
            .find(|(_, b)| Some(b.screen) == n)
            .filter(|(_, b)| peer_closed(b.control) || peer_closed(b.input))
            .map(|(&key, _)| key);
        match closed {
            Some(control) => self.channel_closed(control),
            None => self.state.screen_ends_borrow(conn),
        }
    }

    /// Copies the rectangles `rects` (inside the picture) of buffer `buffer` of the borrow
    /// `key` to the framebuffer, scaled: each read with `vmo_read` (a copy of what the
    /// program wrote, never its live memory) a few rows at a time.
    fn present(&mut self, key: u64, buffer: u8, rects: &[screen::Rect]) {
        let Some(b) = self.borrows.get_mut(&key) else {
            return;
        };
        let Some(&vmo) = b.buffers.get(usize::from(buffer)) else {
            return;
        };
        let bpp = b.bytes_per_pixel();
        let g = b.geometry;
        let stride = g.width as usize;
        let row_bytes = stride * bpp;
        let rows_at_once = (PRESENT_READ / row_bytes.max(1)).max(1);
        let words = (rows_at_once * row_bytes).div_ceil(4);
        if self.scratch.len() < words {
            self.scratch.resize(words, 0);
        }
        let (fb_stride, fb_height) = (self.info.stride as usize, self.info.height as usize);
        for r in rects {
            let mut done = 0u32;
            while done < r.h {
                let h = (r.h - done).min(rows_at_once as u32);
                let part = screen::Rect {
                    x: r.x,
                    y: r.y + done,
                    w: r.w,
                    h,
                };
                done += h;
                // From the start of the part's first row to the end of the part.
                let len = ((h as usize - 1) * stride + (r.x + r.w) as usize) * bpp;
                let offset = (part.y as usize * stride * bpp) as u64;
                // SAFETY: `scratch` holds `words · 4` ≥ `len` initialised bytes, which a `u8`
                // view may alias (any byte is a valid `u8`, and `u8` needs no alignment); the
                // view ends before `scratch` is used as `u32`s below.
                let bytes = unsafe {
                    std::slice::from_raw_parts_mut(self.scratch.as_mut_ptr().cast::<u8>(), len)
                };
                if let Err(e) = vmo_read(vmo, offset, bytes) {
                    if !b.read_failed {
                        b.read_failed = true;
                        let n = b.screen;
                        let _ = debug_format(
                            self.log,
                            format_args!("borrow on {n}: cannot read its buffer: {e:?}"),
                        );
                    }
                    return;
                }
                let rows = if b.format == FORMAT_8 {
                    // SAFETY: as above: `len` initialised bytes of `scratch`, read-only now.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(self.scratch.as_ptr().cast::<u8>(), len)
                    };
                    copy::Rows::Indexed(bytes, &b.palette)
                } else {
                    copy::Rows::Direct(&self.scratch[..len / 4])
                };
                if !copy::present_rect(self.fb, fb_stride, fb_height, rows, stride, part, &g) {
                    return;
                }
            }
        }
    }

    /// Fills the whole framebuffer with `ANSI[0]`: the bars around a borrowed picture.
    fn bars(&mut self) {
        let c = pixel(self.format, ANSI[0]);
        self.fb.fill(c);
    }

    /// A request on the marks connection.
    fn marks_request(&mut self, header: &Header, msg: &[u8]) -> Reply {
        let status = match header.ordinal {
            SET_MARK => match SetMark::decode(msg) {
                Ok(m) => self.state.set_mark(&m.ticket, m.mark),
                Err(status) => status,
            },
            SET_USER => match SetUser::decode(msg) {
                Ok(u) => self.state.set_user(&u.ticket, u.name),
                Err(status) => status,
            },
            _ => UNSUPPORTED,
        };
        Reply::status(header, status)
    }

    /// Carries out what the state asks, in order.
    fn act(&mut self, server: &Server) {
        let (w, h) = (self.width, self.height);
        let stride = self.info.stride as usize;
        let mut buf = vec![0u8; 2048];
        let borrows = &self.borrows;
        self.outbox
            .retry(&mut |c, e| write_event(server, borrows, &mut buf, c, e));
        for action in self.state.take() {
            match action {
                Action::Send { conn, event } => {
                    let borrows = &self.borrows;
                    let mut send = |c, e: &Event| write_event(server, borrows, &mut buf, c, e);
                    if self.outbox.deliver(conn, event, &mut send) == Delivered::FirstDrop {
                        let n = self
                            .state
                            .screen_of(conn)
                            .or_else(|| self.borrows.get(&(conn & !1)).map(|b| b.screen))
                            .unwrap_or(0);
                        self.say(format_args!("screen {n}: its queue is full; input dropped"));
                    }
                }
                Action::Copy { screen, rects } => {
                    if let Some(p) = self.pixels.get(&screen) {
                        copy::copy_rects(self.fb, stride, &p.image(w, h), &rects);
                    }
                }
                Action::Clear => self.clear(),
                Action::Check { screen } => {
                    let same = self
                        .pixels
                        .get(&screen)
                        .is_some_and(|p| copy::matches(self.fb, stride, &p.image(w, h), w, h));
                    let verdict = if same { "matches" } else { "does not match" };
                    self.say(format_args!("front {screen} {verdict} its buffer"));
                }
                Action::Row => self.row(),
                Action::Bars => self.bars(),
                Action::Present {
                    control,
                    buffer,
                    rects,
                } => self.present(control, buffer, &rects),
                Action::EndBorrow { control } => {
                    // Closing its ends and buffers: the program's channels see the peer
                    // closed; the buffers are freed when the program lets go of them too.
                    self.borrows.remove(&control);
                    self.outbox.forget(control);
                    self.outbox.forget(control + 1);
                }
                Action::Log(line) => self.say(format_args!("{line}")),
                Action::Crash => crash(self.log),
            }
        }
        if self.outbox.owes() && !self.resend_armed {
            let armed = timer_set(self.resend, deadline_after(RESEND_NS))
                .and_then(|()| wait_async(self.resend, SIG_SIGNALED, self.port, KEY_RESEND));
            match armed {
                Ok(()) => self.resend_armed = true,
                Err(e) => self.say(format_args!("resend timer: {e:?}")),
            }
        }
    }
}

/// Writes `event` on `conn`, a screen connection or a borrow's channel (by its key):
/// [`Unsent::Full`] if the channel cannot take it now, [`Unsent::Gone`] if it is gone (a
/// connection ends when its `PEER_CLOSED` is read, a borrow when its channel's is).
fn write_event(
    server: &Server,
    borrows: &BTreeMap<u64, BorrowIo>,
    buf: &mut [u8],
    conn: u64,
    event: &Event,
) -> Result<(), Unsent> {
    let len = match event {
        Event::Input(events) => Input {
            events: events.clone(),
        }
        .encode(buf),
        Event::Shown => Shown.encode(buf),
        Event::Front => Front.encode(buf),
        Event::Back => Back.encode(buf),
        Event::TakeBack => TakeBack.encode(buf),
        Event::Presented => Presented.encode(buf),
        Event::Lost => Lost.encode(buf),
        Event::Regained => Regained.encode(buf),
    };
    // An event that does not encode (none do: at most `MAX_INPUTS` inputs) is no one's.
    let Ok(len) = len else {
        return Err(Unsent::Gone);
    };
    let written = if (BORROW_KEYS..KEY_BASE).contains(&conn) {
        let control = conn & !1;
        match borrows.get(&control) {
            Some(b) if conn == control => channel_write(b.control, &buf[..len], &[]),
            Some(b) => channel_write(b.input, &buf[..len], &[]),
            None => Err(Error::PeerClosed),
        }
    } else {
        server.send_event(conn, &buf[..len])
    };
    match written {
        Ok(()) => Ok(()),
        Err(Error::ShouldWait | Error::NoMemory) => Err(Unsent::Full),
        Err(_) => Err(Unsent::Gone),
    }
}

/// Whether the channel `h`'s peer has closed (looked at now, without waiting).
fn peer_closed(h: Handle) -> bool {
    wait_one(h, SIG_PEER_CLOSED, 0).is_ok_and(|seen| seen & SIG_PEER_CLOSED != 0)
}

/// Ctrl+Alt+F11 in a test image (ruling H7): a write through a null pointer, so the kernel
/// kills `dispd` with its framebuffer mapping live (`init  dispd crashed (killed by 14)`).
fn crash(log: Handle) -> ! {
    let _ = debug_write(log, "crashing on purpose (test_crash_key)");
    // SAFETY: none: this faults, on purpose; the kernel ends the process.
    unsafe {
        std::arch::asm!("mov dword ptr [{p}], 0", p = in(reg) 0usize, options(nostack));
    }
    unreachable!("a write to address 0 faults")
}

impl Handler for Display {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let node = open.flags & dir::NODE != 0;
        let access = match (open.from, open.path, node) {
            (None, "", false) => Access::Screen,
            // Only its supervisor sends a `NODE` open on `outgoing`, and on its own behalf.
            (None, MARKS_NODE, true) if open.on_behalf_of.is_none() => Access::MarksNode,
            (None, _, _) => return Err(NOT_FOUND),
            (Some(from), path, _) => match self.access.get(&from) {
                Some(Access::MarksNode) if path.is_empty() => Access::Marks,
                Some(Access::MarksNode) => return Err(NOT_FOUND),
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
        let Ok(header) = Header::decode(msg) else {
            close(handles);
            return None;
        };
        let access = self.access.get(&conn).copied();
        if access == Some(Access::Screen) && header.ordinal == BORROW && header.txid != 0 {
            return Some(self.borrow(conn, &header, msg, handles));
        }
        close(handles);
        match access {
            Some(Access::Screen) => self.screen_request(conn, &header, msg),
            Some(Access::Marks) => Some(self.marks_request(&header, msg)),
            Some(Access::MarksNode) | None => Some(Reply::status(&header, NOT_FOUND)),
        }
    }

    fn closed(&mut self, conn: u64) {
        self.access.remove(&conn);
        self.outbox.forget(conn);
        self.detach(conn);
    }
}

/// One packet: the server's, the minute tick, the retry or resend timer, or a device's.
fn handle(d: &mut Display, server: &mut Server, packet: &Packet) {
    if server.owns(packet.key) {
        server.dispatch(packet, d);
        return;
    }
    match packet.key {
        KEY_MINUTE => {
            d.row();
            d.arm_minute();
        }
        KEY_RETRY => d.retry(),
        // What is owed is written when the state's actions are carried out, after this.
        KEY_RESEND => d.resend_armed = false,
        key if d.borrows.contains_key(&key) => d.control(key),
        // Only its `PEER_CLOSED` is watched: the borrower is gone.
        key if key & 1 == 1 && d.borrows.contains_key(&(key - 1)) => d.channel_closed(key - 1),
        key => {
            if let Some(i) = d.devices.iter().position(|dev| dev.key == key) {
                d.input(i);
            }
        }
    }
}

/// Claims the screen, retrying `Busy` for up to [`CLAIM_NS`].
fn claim(log: Handle, grant: Handle) -> Result<(Handle, FramebufferInfo), Error> {
    let until = deadline_after(CLAIM_NS);
    loop {
        match framebuffer_claim(grant) {
            Err(Error::Busy) if clock_get() < until => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => {
                let _ = debug_format(log, format_args!("cannot claim the screen: {e:?}"));
                return Err(e);
            }
            Ok(claimed) => return Ok(claimed),
        }
    }
}

/// Measures the copies with a scratch object the size of the screen area, given back after.
fn measure(log: Handle, fb: &mut [u32], info: &FramebufferInfo, height: u32) {
    let bytes = u64::from(info.width) * u64::from(height) * 4;
    let scratch = vmo_create(bytes)
        .and_then(|vmo| vm::map_anywhere(vmo, bytes, MAP_WRITE).map(|addr| (vmo, addr)));
    let (vmo, addr) = match scratch {
        Ok(s) => s,
        Err(e) => {
            let _ = debug_format(log, format_args!("copy: no room to measure: {e:?}"));
            return;
        }
    };
    {
        // SAFETY: `addr` maps `bytes` writable bytes until the `unmap` below, and nothing
        // else refers to them.
        let source = unsafe {
            std::slice::from_raw_parts_mut(addr as usize as *mut u32, (bytes / 4) as usize)
        };
        source.fill(pixel(
            Format {
                red_shift: info.red_shift,
                green_shift: info.green_shift,
                blue_shift: info.blue_shift,
            },
            TERM_BG,
        ));
        let cost = copy::measure(
            fb,
            info.stride as usize,
            info.width,
            info.height,
            height,
            source,
            &mut clock_get,
        );
        let _ = debug_format(log, format_args!("{}", cost.line()));
    }
    let _ = vm::unmap(addr, bytes);
    close(&[vmo]);
}

/// Opens `path` (waiting up to [`OPEN_NS`] for it), logging `<name> open` or why not.
fn open_device(log: Handle, view: Handle, path: &str, name: &str) -> Option<Handle> {
    match ns::open_wait(view, path, 0, deadline_after(OPEN_NS)) {
        Ok((conn, _)) => {
            let _ = debug_format(log, format_args!("{name} open"));
            Some(conn)
        }
        Err(s) => {
            let _ = debug_format(log, format_args!("cannot open {path}: {}", StatusName(s)));
            None
        }
    }
}

/// The wall clock: `/dev/rtc0` is waited for (so `std`'s one read finds it), then
/// `SystemTime::now()` reads it. Unix seconds, and the monotonic time they were read at.
fn wall_clock(log: Handle, view: Handle) -> (i64, u64) {
    match ns::open_wait(view, "/dev/rtc0", 0, deadline_after(OPEN_NS)) {
        Ok((conn, _)) => close(&[conn]),
        Err(s) => {
            let _ = debug_format(
                log,
                format_args!("cannot open /dev/rtc0: {}", StatusName(s)),
            );
        }
    }
    let mono = clock_get();
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    (wall, mono)
}

fn run() -> u8 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let (Some(view), Some(outgoing), Some(grant)) = (
        boot.take("ns"),
        boot.take("outgoing"),
        boot.take("framebuffer"),
    ) else {
        let _ = debug_write(log, "missing ns, outgoing or framebuffer");
        return 1;
    };
    let (settings, problems) = settings::read();
    for line in problems {
        let _ = debug_format(log, format_args!("{line}"));
    }

    let Ok((claimed, info)) = claim(log, grant) else {
        return 3;
    };
    close(&[grant]);
    if info.height <= BAR || info.width == 0 || info.stride < info.width {
        let _ = debug_format(
            log,
            format_args!("the screen is too small: {}x{}", info.width, info.height),
        );
        return 3;
    }
    // Kept for life, with `claimed` (never closed): the kernel takes the screen back when
    // `dispd` ends, by exit or by a kill, and not before.
    let fb_addr = match vm::map_anywhere(claimed, info.size, MAP_WRITE) {
        Ok(a) => a,
        Err(e) => {
            let _ = debug_format(log, format_args!("cannot map the screen: {e:?}"));
            return 3;
        }
    };
    // SAFETY: the mapping holds `size` ≥ `stride · height · 4` bytes, is never unmapped, and
    // only this thread uses it.
    let fb: &'static mut [u32] = unsafe {
        std::slice::from_raw_parts_mut(
            fb_addr as usize as *mut u32,
            (u64::from(info.stride) * u64::from(info.height)) as usize,
        )
    };
    let _ = debug_format(
        log,
        format_args!("claimed the screen {}x{}", info.width, info.height),
    );
    let height = info.height - BAR;
    measure(log, fb, &info, height);

    let format = Format {
        red_shift: info.red_shift,
        green_shift: info.green_shift,
        blue_shift: info.blue_shift,
    };
    let (Ok(port), Ok(minute), Ok(retry), Ok(resend)) = (
        port_create(),
        timer_create(),
        timer_create(),
        timer_create(),
    ) else {
        let _ = debug_write(log, "no port or timer");
        return 2;
    };
    // Opens of /svc/display and the marks node wait in `outgoing` until the loop runs.
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "cannot serve /svc/display");
        return 2;
    };
    server.set_log(log);
    let config = settings::config(&settings, info.width, height, info.height);
    let mut d = Display {
        log,
        view,
        port,
        fb,
        info,
        format,
        width: info.width,
        height,
        state: State::new(config),
        settings,
        cache: GlyphCache::new(status::FONT, FONT_MONO_PX, format),
        access: BTreeMap::new(),
        pixels: BTreeMap::new(),
        devices: [
            Device {
                path: "/dev/kbd0",
                name: "keyboard",
                key: KEY_KBD,
                conn: None,
                retry_at: None,
                failure_said: false,
            },
            Device {
                path: "/dev/mouse0",
                name: "mouse",
                key: KEY_MOUSE,
                conn: None,
                retry_at: None,
                failure_said: false,
            },
        ],
        wall_s: 0,
        mono_ns: clock_get(),
        minute,
        retry,
        retry_watched: false,
        outbox: Outbox::default(),
        resend,
        resend_armed: false,
        // Device input (64 events), a `PRESENT` (64 rectangles) or a `SET_PALETTE`.
        buf: vec![0u8; sumi_proto::HEADER_LEN + 2048],
        borrows: BTreeMap::new(),
        borrow_seq: 0,
        scratch: Vec::new(),
    };
    d.clear();
    d.row();
    for i in 0..d.devices.len() {
        let (path, name) = (d.devices[i].path, d.devices[i].name);
        d.devices[i].conn = open_device(log, view, path, name);
        if d.devices[i].conn.is_some() {
            d.watch(i);
        } else {
            // `open_device` said why: the outage's one line.
            d.devices[i].failure_said = true;
            d.later(i);
        }
    }
    let (wall_s, mono_ns) = wall_clock(log, view);
    d.wall_s = wall_s;
    d.mono_ns = mono_ns;
    let clock = status::clock(wall_s, d.settings.timezone.offset_minutes);
    let _ = debug_format(
        log,
        format_args!("the time is {clock} {}", d.settings.timezone),
    );
    d.row();
    d.arm_minute();

    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return 4;
            }
        };
        handle(&mut d, &mut server, &packet);
        for _ in 0..DRAIN {
            match port_wait(port, 0) {
                Ok(p) => handle(&mut d, &mut server, &p),
                Err(_) => break,
            }
        }
        d.act(&server);
    }
}
