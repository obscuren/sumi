//! The program: the screen, the terminal, the keys and the loop (see `main.rs`); the handover
//! to `/admin/login` is in `handover.rs`, the session and job connections in `session.rs`, the
//! log screen's mode in `program/logmode.rs`.

use std::process::ExitCode;
use std::time::Instant;

use consoled::history::Bounded;

use consoled::screen::{
    self, Draw, GROWTH_BYTES, LOG_RECORDS_BYTES, MAX_PIXELS, PADDING, RowCells, Screen,
};
use sumi_abi::MSG_MAX_BYTES;
use sumi_blit::Format;
use sumi_config::console;
use sumi_glyphs::GlyphCache;
use sumi_proto::header::Header;
use sumi_proto::screen::{
    Attach, Attached, BACK, BORROW, Damage, FRONT, INPUT, Input, Rect, SHOWN, TAKE_BACK, Ticket,
};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED,
    bootstrap, call, channel_read, channel_write, deadline_after, debug_format, debug_write, ns,
    port_create, port_wait, timer_cancel, timer_create, timer_set, vm, wait_async,
};
use sumi_style::{FONT_MONO_PX, TERM_BG};

use sumi_term::keys::{self, KeyModes, Mods, usage};
use sumi_term::layout::Layout;
use sumi_term::render::Renderer;
use sumi_term::screen::{CellRange, Terminal};

use consoled::session::KEY_SESSION;
pub use consoled::session::{READS_PER_WAKE, Tty, close, status_of};

mod logmode;
use logmode::LogMode;

pub const MS: u64 = 1_000_000;
pub const SECOND: u64 = 1_000 * MS;
/// The work thread's stack (ruling H25).
pub const STACK: usize = 1 << 20;
/// The cursor's blink, on and off (desktop spec §5.1).
const BLINK_NS: u64 = 530 * MS;
/// How long one open of `/svc/display` or `/admin/login` may take.
pub const OPEN_NS: u64 = SECOND;
/// How long `dispd` may take to answer an `Attach`.
const ATTACH_NS: u64 = 5 * SECOND;
/// The wait before `/svc/display` is opened again.
const DISPLAY_RETRY_NS: u64 = 100 * MS;
/// The most packets taken after the first before the screen is drawn.
const DRAIN: usize = 64;
const FONT: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
const DISPLAY: &str = "/svc/display";
/// Port keys; a job's are from [`session::JOB_KEYS`](consoled::session::JOB_KEYS), a sub-session's
/// from [`session::SUBSESSION_KEYS`](consoled::session::SUBSESSION_KEYS).
const KEY_SCREEN: u64 = 1;

const KEY_BLINK: u64 = 3;
const KEY_SYNC: u64 = 4;
pub const KEY_LOGIN: u64 = 5;
pub const KEY_LOGIN_REPLY: u64 = 6;
const KEY_DISPLAY: u64 = 7;
/// The log reader's (log mode).
const KEY_LOG: u64 = 8;
/// The answer to a `Reticket` (ruling K20).
pub const KEY_RETICKET: u64 = 9;
/// Its lifecycle channel (shutdown spec §6.5): below the jobs' keys.
const KEY_LIFECYCLE: u64 = 10;

pub fn main() -> ExitCode {
    let worker = std::thread::Builder::new()
        .name("consoled".into())
        .stack_size(STACK)
        .spawn(run);
    match worker.map(|w| w.join()) {
        Ok(Ok(code)) => ExitCode::from(code),
        _ => ExitCode::from(5),
    }
}

/// A screen's pixel object, mapped writable; let go (unmapped, closed) when dropped.
struct Pixels {
    vmo: Handle,
    addr: u64,
    bytes: u64,
    attached: Attached,
}

impl Pixels {
    fn slice(&mut self) -> &mut [u32] {
        // SAFETY: `addr` maps `bytes` = `stride · height · 4` writable bytes until `drop`, and
        // nothing else in this process refers to them (one thread draws). `dispd` maps the
        // same memory and reads it while this slice may live: a cross-process race the Rust
        // model cannot express, accepted because `u32` has no invalid values, so the worst it
        // gives is a torn picture on the screen, and by the drawing rule (plan 7c Review
        // Focus 2) this console does not draw between a `Present` and its `Shown`, which is
        // when `dispd` copies.
        unsafe {
            std::slice::from_raw_parts_mut(
                self.addr as usize as *mut u32,
                (self.bytes / 4) as usize,
            )
        }
    }

    fn format(&self) -> Format {
        Format {
            red_shift: self.attached.red_shift,
            green_shift: self.attached.green_shift,
            blue_shift: self.attached.blue_shift,
        }
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        let _ = vm::unmap(self.addr, self.bytes);
        close(&[self.vmo]);
    }
}

/// Opens `/svc/display`, attaches as screen `n` and maps the object. `Err` says why not.
fn attach(view: Handle, n: u8) -> Result<(Handle, Pixels), String> {
    let (conn, _) = ns::open(view, DISPLAY, 0, deadline_after(OPEN_NS))
        .map_err(|s| format!("{DISPLAY}: {}", StatusName(s)))?;
    match attach_on(conn, n) {
        Ok(p) => Ok((conn, p)),
        Err(why) => {
            close(&[conn]);
            Err(why)
        }
    }
}

fn attach_on(conn: Handle, n: u8) -> Result<Pixels, String> {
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
        deadline_after(ATTACH_NS),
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
    // The size comes from a peer: a screen too big to map is refused, not mapped.
    let pixels = u64::from(attached.stride) * u64::from(attached.height);
    if pixels > MAX_PIXELS {
        close(&[vmo]);
        return Err(format!(
            "Attach: a screen of {}x{} is too big",
            attached.stride, attached.height
        ));
    }
    let bytes = pixels * 4;
    let addr = vm::map_anywhere(vmo, bytes, MAP_WRITE).map_err(|e| {
        close(&[vmo]);
        format!("map: {e:?}")
    })?;
    Ok(Pixels {
        vmo,
        addr,
        bytes,
        attached,
    })
}

/// Everything the loop works on.
pub struct Console {
    pub n: u8,
    pub tty: Tty,
    pub view: Handle,

    pub hostname: String,
    layout: &'static Layout,

    glyphs: GlyphCache,
    renderer: Renderer,

    /// What the terminal's rows may hold, which sets its history (task 5 fix round 1).
    row_cells: RowCells,
    /// The bytes of history (`scrollback`, as the start-time check left it).
    scrollback: usize,
    screen: Screen,

    pixels: Option<Pixels>,
    /// The ticket of the screen last attached (handed to `/admin/login` with the session).
    pub ticket: Ticket,
    pub handover: crate::handover::Handover,
    blink: Handle,
    blink_armed: bool,
    sync: Handle,
    sync_armed: bool,
    pub login_timer: Handle,
    pub login_armed: bool,
    /// When the login timer is next due ([`Console::login_timer_fired`]).
    pub login_deadline: u64,
    display_timer: Handle,
    display_said: bool,
    buf: Vec<u8>,
    /// `consoled log`: the F12 log screen and `/svc/log` (no jobs, no session).
    logmode: Option<LogMode>,
}

impl Console {
    /// Prints the greeting (a new console, or after a hang-up).
    pub fn banner(&mut self) {
        let line = format!(
            "Sumi {} on \x1b[34m{}\x1b[0m, console {}\r\n\r\n",
            env!("CARGO_PKG_VERSION"),
            self.hostname,
            self.n
        );
        self.tty.term.feed(line.as_bytes());
    }

    /// Prints `text` dimmed on a line of its own: SGR 90 is the theme's `ANSI[8]`.
    pub fn note(&mut self, text: &str) {
        let line = format!("\x1b[90m{text}\x1b[0m\r\n");
        self.tty.term.feed(line.as_bytes());
    }

    /// Watches the screen connection.
    fn watch_screen(&mut self) {
        let Some(conn) = self.tty.display else { return };
        if let Err(e) = wait_async(
            conn,
            SIG_READABLE | SIG_PEER_CLOSED,
            self.tty.port,
            KEY_SCREEN,
        ) {
            self.tty.say(format_args!("cannot watch the screen: {e:?}"));
            self.lose_screen();
        }
    }

    /// The screen connection closed (`dispd` ended): the pixel object goes at once (it is
    /// charged to `dispd`'s job while held), and attaching again starts.
    fn lose_screen(&mut self) {
        self.tty.borrow_lost();
        self.pixels = None;
        if let Some(conn) = self.tty.display.take() {
            close(&[conn]);
        }
        self.tty
            .say(format_args!("{DISPLAY} closed; attaching again"));
        self.display_said = false;
        self.retry_display();
    }

    fn retry_display(&mut self) {
        let armed =
            timer_set(self.display_timer, deadline_after(DISPLAY_RETRY_NS)).and_then(|()| {
                wait_async(self.display_timer, SIG_SIGNALED, self.tty.port, KEY_DISPLAY)
            });
        if let Err(e) = armed {
            self.tty.say(format_args!("display timer: {e:?}"));
        }
    }

    /// Attaches again (the display timer fired).
    fn reattach(&mut self) {
        match attach(self.view, self.n) {
            Ok((conn, pixels)) => self.attached(conn, pixels),
            Err(why) => {
                if !self.display_said {
                    self.display_said = true;
                    self.tty.say(format_args!("cannot attach yet: {why}"));
                }
                self.retry_display();
            }
        }
    }

    /// Screen `conn` with `pixels` is ours: the grid follows its size (programs are told of a
    /// change), and it is drawn whole.
    fn attached(&mut self, conn: Handle, pixels: Pixels) {
        let a = pixels.attached;
        if pixels.format() != self.glyphs.format() {
            self.glyphs = GlyphCache::new(FONT, FONT_MONO_PX, pixels.format());
            self.tty.cell = self.glyphs.cell_size();
            self.renderer = renderer(pixels.format(), self.tty.cell);
            self.tty.term.set_cell_size(self.tty.cell);
        }
        let (cols, rows) = screen::grid(a.width, a.height, self.tty.cell);
        if (cols, rows) != (self.tty.term.cols(), self.tty.term.rows()) {
            // The history shrinks first, to what the rows may hold during and after the
            // resize: the memory stays within the budget throughout.
            if cols != self.tty.term.cols() {
                self.row_cells.resized(cols);
            }
            let lines = self.row_cells.history(rows, self.scrollback);
            self.tty.term.resize(cols, rows, lines);
            self.resized();
        }
        let old = std::mem::replace(&mut self.ticket, a.ticket);
        self.tty.display = Some(conn);
        self.pixels = Some(pixels);
        self.screen.attached(self.tty.term.rows());
        self.watch_screen();
        self.tty.say(format_args!("attached {}", self.n));
        self.log_attached();
        // Attached again (`dispd` restarted): the login service knows the session by the old
        // ticket, and sets the mark and user again under the new one (ruling K20).
        if old != [0; 16] && old != self.ticket {
            self.reticket(old);
        }
    }

    /// Reads the screen connection's events.
    fn screen_events(&mut self) {
        let Some(conn) = self.tty.display else { return };
        let mut handles = [Handle(0); 4];
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut self.buf, &mut handles, &mut info) {
                Ok(()) => {
                    let got = handles[..(info.handles as usize).min(handles.len())].to_vec();
                    let len = (info.bytes as usize).min(self.buf.len());
                    let msg = self.buf[..len].to_vec();
                    match Header::decode(&msg) {
                        // The answer to a `BORROW` sent on (the only request `consoled` makes
                        // on its screen connection once attached).
                        Ok(h) if h.txid != 0 && h.ordinal == BORROW => {
                            self.tty.borrow_reply(h.txid, &msg, &got);
                        }
                        _ => {
                            close(&got);
                            self.screen_event(&msg);
                        }
                    }
                }
                Err(Error::ShouldWait) => {
                    self.watch_screen();
                    return;
                }
                Err(_) => {
                    self.lose_screen();
                    return;
                }
            }
        }
        self.watch_screen();
    }

    fn screen_event(&mut self, msg: &[u8]) {
        let Ok(header) = Header::decode(msg) else {
            return;
        };
        match header.ordinal {
            sumi_proto::screen::BROADCAST => {
                if let Ok(b) = sumi_proto::screen::Broadcast::decode(msg) {
                    self.tty
                        .term
                        .feed(format!("\r\n\r\n{}\r\n\r\n", b.text).as_bytes());
                    self.tty
                        .say(format_args!("console {}: broadcast shown", self.n));
                }
            }
            SHOWN => self.screen.shown(),
            FRONT => {
                self.screen.front();
                self.arm_blink();
                self.log_front(true);
            }
            BACK => {
                self.screen.back();
                self.damage_cursor();
                self.log_front(false);
            }
            INPUT => {
                if let Ok(input) = Input::decode(msg) {
                    for e in &input.events {
                        self.key(e);
                    }
                }
            }
            // Ctrl+Alt+Backspace took the borrowed screen back: the session is interrupted.
            TAKE_BACK => {
                let outs = self.tty.jobs.taken_back();
                if self.tty.log_frames && !outs.is_empty() {
                    self.tty.say(format_args!("screen taken back"));
                }
                self.tty.apply(outs);
            }
            // Anything else from `dispd` (a later protocol's events) changes nothing here.
            _ => {}
        }
    }

    /// One input event in front.
    fn key(&mut self, e: &sumi_proto::screen::ScreenInput) {
        // Presses and repeats of keys; releases and the mouse send nothing (yet).
        if e.kind != sumi_proto::input::KEY || !matches!(e.value, 1 | 2) {
            return;
        }
        let mods = Mods((e.mods & sumi_proto::screen::mods::ALL) as u8);
        if (usage::MODIFIERS_FIRST..=usage::MODIFIERS_LAST).contains(&e.code) {
            return;
        }
        if self.logmode.is_some() {
            self.log_key(e.code, mods);
            return;
        }
        if let Some(pages) = screen::scroll_key(e.code, mods) {
            let page = self.tty.term.rows().saturating_sub(1).max(1) as i32;
            self.tty.term.scroll_display(pages * page);
            return;
        }
        if self.tty.term.display_offset() != 0 {
            self.tty.term.reset_display_offset();
        }
        let m = self.tty.term.modes();
        let key_modes = KeyModes {
            app_cursor: m.app_cursor,
            app_keypad: m.app_keypad,
        };
        let out = keys::encode(e.code, mods, &key_modes, self.layout);
        if out.as_bytes().is_empty() {
            return;
        }
        let outs = self.tty.jobs.key(out.as_bytes());
        self.tty.apply(outs);
    }

    fn arm_blink(&mut self) {
        if self.blink_armed {
            return;
        }
        let armed = timer_set(self.blink, deadline_after(BLINK_NS))
            .and_then(|()| wait_async(self.blink, SIG_SIGNALED, self.tty.port, KEY_BLINK));
        match armed {
            Ok(()) => self.blink_armed = true,
            Err(e) => self.tty.say(format_args!("blink timer: {e:?}")),
        }
    }

    fn blinked(&mut self) {
        self.blink_armed = false;
        if self.screen.blink() {
            self.damage_cursor();
            self.arm_blink();
        } else {
            let _ = timer_cancel(self.blink);
        }
    }

    fn damage_cursor(&mut self) {
        if let Some(r) = self.tty.term.cursor_range() {
            self.screen.damage(&[r]);
        }
    }

    /// Arms the timer for the end of a synchronised update in progress, if any.
    fn arm_sync(&mut self) {
        if self.sync_armed {
            return;
        }
        let Some(deadline) = self.tty.term.sync_deadline() else {
            return;
        };
        let left = deadline.saturating_duration_since(Instant::now());
        let ns = u64::try_from(left.as_nanos()).unwrap_or(u64::MAX);
        let armed = timer_set(self.sync, deadline_after(ns))
            .and_then(|()| wait_async(self.sync, SIG_SIGNALED, self.tty.port, KEY_SYNC));
        match armed {
            Ok(()) => self.sync_armed = true,
            Err(e) => self.tty.say(format_args!("sync timer: {e:?}")),
        }
    }

    /// After a batch of packets: the terminal's replies go to the job in front, its damage is
    /// collected, and the screen drawn if it may be.
    fn settle(&mut self) {
        let replies = self.tty.term.take_replies();
        if !replies.is_empty() {
            let outs = self.tty.jobs.replies(&replies);
            self.tty.apply(outs);
        }
        if let Some(lines) = self.tty.term.take_trimmed() {
            self.tty.say(format_args!(
                "history held to {lines} lines: the terminal reached its memory budget"
            ));
        }
        // The log screen: a count `dispd` was not told (its channel was full) is told now,
        // not only at the next record (T6-M3).
        self.log_tell();
        // `damage` also ends a synchronised update whose time ran out.
        let damage = self.tty.term.damage();
        self.screen.damage(&damage);
        self.arm_sync();
        self.draw();
    }

    /// Draws what [`Screen::take`] allows into the buffer and sends its `Damage`.
    fn draw(&mut self) {
        let (Some(conn), Some(pixels)) = (self.tty.display, self.pixels.as_mut()) else {
            return;
        };
        let Some(draw) = self.screen.take() else {
            return;
        };
        let stride = pixels.attached.stride as usize;
        let (cols, rows) = (self.tty.term.cols(), self.tty.term.rows());
        let cursor_on = self.screen.cursor_on();
        let rects = match draw {
            Draw::Whole => {
                let bg = self.glyphs.format().pixel(TERM_BG.0, TERM_BG.1, TERM_BG.2);
                let dst = pixels.slice();
                dst.fill(bg);
                let all: Vec<CellRange> = (0..rows)
                    .map(|row| CellRange {
                        row,
                        left: 0,
                        right: cols - 1,
                    })
                    .collect();
                self.renderer.draw(
                    &mut self.glyphs,
                    &self.tty.term,
                    &all,
                    dst,
                    stride,
                    cursor_on,
                );
                vec![Rect {
                    x: 0,
                    y: 0,
                    w: pixels.attached.width,
                    h: pixels.attached.height,
                }]
            }
            Draw::Cells(ranges) => {
                let drawn = self.renderer.draw(
                    &mut self.glyphs,
                    &self.tty.term,
                    &ranges,
                    pixels.slice(),
                    stride,
                    cursor_on,
                );
                screen::damage_rects(&drawn)
            }
        };
        if rects.is_empty() {
            self.screen.shown();
            return;
        }
        let mut buf = [0u8; 2048];
        let sent = Damage { rects }
            .encode(&mut buf)
            .map_err(|_| Error::Invalid)
            .and_then(|len| channel_write(conn, &buf[..len], &[]));
        if let Err(e) = sent {
            // Not sent: nothing will be shown for it, so the next draw is whole. A closed
            // connection is found when its `PEER_CLOSED` is read.
            if e != Error::PeerClosed {
                self.tty.say(format_args!("Damage: {e:?}"));
            }
            self.screen.redraw();
        }
    }

    /// One packet.
    fn handle(&mut self, packet: &Packet) {
        if self.log_owns(packet.key) {
            self.log_serve(packet);
            return;
        }
        match packet.key {
            KEY_LOG => self.log_ready(),
            KEY_SCREEN => self.screen_events(),
            KEY_BLINK => self.blinked(),
            KEY_SYNC => self.sync_armed = false,
            KEY_DISPLAY => self.reattach(),
            KEY_LOGIN => self.login_timer_fired(),
            KEY_LOGIN_REPLY => self.login_reply(),
            KEY_RETICKET => self.reticket_reply(),
            KEY_LIFECYCLE => {}
            KEY_SESSION => {
                let was = self.tty.connected();
                self.tty.session_requests(0);
                if was && !self.tty.connected() {
                    self.tty
                        .say(format_args!("the session ended; handing over a new one"));
                    self.clear_screen();
                    self.login();
                }
            }
            key => self.tty.job_packet(key),
        }
    }

    /// The session is gone (spec §12.6): the screen is cleared, the greeting printed again,
    /// and history given up to the last session's output comes back.
    pub fn clear_screen(&mut self) {
        self.tty.term.reset();
        self.tty.term.feed(b"\x1b[H\x1b[2J\x1b[3J");
        let rows = self.tty.term.rows();
        self.tty
            .term
            .set_history(self.row_cells.history(rows, self.scrollback));
        self.banner();
    }

    /// Tells the session and every job the new size.
    fn resized(&mut self) {
        let size = self.tty.size();
        self.tty.send_resized(size);
    }
}

fn renderer(format: Format, cell: (u32, u32)) -> Renderer {
    let mut r = Renderer::new(format, cell);
    r.origin = (PADDING, PADDING);
    r
}

/// Attaches screen `n`, waiting as long as it takes (`dispd` may be starting).
fn first_attach(log: Handle, view: Handle, n: u8) -> (Handle, Pixels) {
    let mut said = false;
    loop {
        match attach(view, n) {
            Ok(a) => return a,
            Err(why) => {
                if !said {
                    said = true;
                    let _ = debug_format(log, format_args!("cannot attach yet: {why}"));
                }
                std::thread::sleep(std::time::Duration::from_nanos(DISPLAY_RETRY_NS));
            }
        }
    }
}

/// The console number from the arguments: 1–5, or `log` (screen 12, the log screen).
fn console_number() -> Option<u8> {
    let arg = std::env::args().nth(1)?;
    if arg == "log" {
        return Some(sumi_proto::screen::LOG_SCREEN);
    }
    arg.parse::<u8>()
        .ok()
        .filter(|n| sumi_proto::term::valid_console(*n))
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

fn run() -> u8 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let (Some(n), Some(view)) = (console_number(), boot.take("ns")) else {
        let _ = debug_write(log, "usage: consoled 1-5, with an ns");
        return 1;
    };
    // `dispd` logs what is wrong with the file; the defaults stand here too.
    let (settings, _) = console::load(std::fs::read(console::PATH).map_err(|e| e.to_string()));
    let layout = Layout::by_name(&settings.keyboard)
        .or_else(|| Layout::by_name("us"))
        .expect("the us layout is compiled in");
    let timers = (
        port_create(),
        timer_create(),
        timer_create(),
        timer_create(),
        timer_create(),
    );
    let (Ok(port), Ok(blink), Ok(sync), Ok(login_timer), Ok(display_timer)) = timers else {
        let _ = debug_write(log, "no port or timer");
        return 2;
    };
    // A `STOP` on its `lifecycle` (shutdown spec §6.5; the log screen too): it exits 0 at once.
    // A console started without one (by hand) is never stopped politely.
    let own = sumi_rt::lifecycle::take();
    if let Some(own) = own
        && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }

    // The log screen holds the system log's source, and serves `/svc/log` on `outgoing`.
    let logmode = if n == sumi_proto::screen::LOG_SCREEN {
        let (Some(source), Some(outgoing)) = (boot.take("log_source"), boot.take("outgoing"))
        else {
            let _ = debug_write(log, "the log screen needs log_source and outgoing");
            return 1;
        };
        match LogMode::new(port, source, outgoing, log) {
            Ok(lm) => Some(lm),
            Err(why) => {
                let _ = debug_format(log, format_args!("{why}"));
                return 3;
            }
        }
    } else {
        None
    };

    let (conn, pixels) = first_attach(log, view, n);
    let format = pixels.format();
    let glyphs = GlyphCache::new(FONT, FONT_MONO_PX, format);
    let cell = glyphs.cell_size();
    let (cols, rows) = screen::grid(pixels.attached.width, pixels.attached.height, cell);
    // The history fits the `scrollback` budget (task 5 fix round 1), not a fixed line count,
    // and is held to it by measurement ([`Bounded`]): the heap now, plus the budget (and the
    // log screen's records).
    let row_cells = RowCells::new(cols);
    let mut term = Terminal::new(cols, rows, row_cells.history(rows, settings.scrollback));
    term.set_cell_size(cell);
    let records = if logmode.is_some() {
        LOG_RECORDS_BYTES
    } else {
        0
    };
    let mut term = Bounded::new(term, settings.scrollback + records);
    // The budget must fit the job's `frames` cap, which this program cannot read: it reserves
    // the budget and what grows besides, once (the heap keeps what it maps, ready for the
    // history), and halves the budget until that fits (ruled (b)).
    let (scrollback, warning) =
        screen::fitting_budget(settings.scrollback, GROWTH_BYTES + records, |bytes| {
            Vec::<u8>::new().try_reserve_exact(bytes).is_ok()
        });
    if let Some(warning) = warning {
        let _ = debug_format(log, format_args!("{warning}"));
        term.set_budget(scrollback + records);
        term.set_history(row_cells.history(rows, scrollback));
    }
    let mut c = Console {
        n,
        view,
        tty: Tty::new(port, term, cell, Some(log), settings.test_log_frames),
        hostname: settings.hostname.clone(),
        layout,

        glyphs,
        renderer: renderer(format, cell),
        row_cells,
        scrollback,
        screen: Screen::new(rows),

        pixels: None,
        ticket: [0; 16],
        handover: Default::default(),
        blink,
        blink_armed: false,
        sync,
        sync_armed: false,
        login_timer,
        login_armed: false,
        login_deadline: 0,
        display_timer,
        display_said: false,
        buf: vec![0u8; MSG_MAX_BYTES],
        logmode,
    };
    c.attached(conn, pixels);
    if c.logmode.is_some() {
        // Everything the log holds, from its oldest record on; then the reader is watched.
        c.log_ready();
    } else {
        c.banner();
        c.login();
    }
    c.settle();

    loop {
        let packet = match port_wait(port, sumi_rt::WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return 4;
            }
        };
        if stop_asked(own, port, &packet) {
            return 0;
        }
        c.handle(&packet);
        for _ in 0..DRAIN {
            match port_wait(port, 0) {
                Ok(p) if stop_asked(own, port, &p) => return 0,
                Ok(p) => c.handle(&p),
                Err(_) => break,
            }
        }
        c.settle();
    }
}
