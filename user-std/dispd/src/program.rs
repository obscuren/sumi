//! The program: system calls around the library (see `main.rs`); the devices and the wall clock
//! are in `program/devices.rs`, borrowing in `program/borrow.rs`, the admin box's connection in
//! `program/prompt.rs`.

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use dispd::copy::{self, Image};
use dispd::outbox::{Delivered, Outbox, Unsent};
use dispd::settings;
use dispd::shift::ShiftLatch;
use dispd::state::{Action, BorrowIds, Event, Geometry, State};
use dispd::status;
use sumi_abi::MSG_MAX_HANDLES;
use sumi_blit::Format;
use sumi_config::console::{DialogRow, Settings};
use sumi_glyphs::GlyphCache;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::input::DeviceMessage;
use sumi_proto::screen::{
    self, ATTACH, Attach, Attached, BORROW, Back, Borrowed, DAMAGE, Damage, FORMAT_8, Front, Input,
    Lost, PRESENT, Present, Presented, Regained, SET_MARK, SET_PALETTE, SET_USER, SetMark,
    SetPalette, SetUser, Shown, TAKE_BACK, TakeBack, Ticket, UNSEEN, Unseen,
};
use sumi_proto::{BAD_MESSAGE, NOT_FOUND, OK, Status, UNSUPPORTED, from_error, kind};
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
/// Its lifecycle channel (shutdown spec §6.5).
const KEY_LIFECYCLE: u64 = 7;
const KEY_SCANOUT: u64 = 8;
/// A borrow's channels: its control channel's key is `BORROW_KEYS + 2·k`, its input
/// channel's the next (below the server's keys).
const BORROW_KEYS: u64 = 1 << 40;
/// The most bytes of a borrowed buffer read at once to copy it (whole rows, at least one).
const PRESENT_READ: usize = 256 << 10;
use dispd::access::Access;

mod borrow;
mod consent;
mod desktop;
mod devices;
mod login;
mod output;
mod power;
mod prompt;
mod startup_key;

use devices::{open_device, wall_clock};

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

struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        close(&[self.0]);
    }
}
impl Owned {
    fn give(self) -> Handle {
        let h = self.0;
        std::mem::forget(self);
        h
    }
}

/// The pixel of `c` in `format`.
fn pixel(format: Format, c: Rgb) -> u32 {
    format.pixel(c.0, c.1, c.2)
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
    /// The one-shot control wake is held until an output reader retires.
    deferred: bool,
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
    generation: u64,
}

/// Everything the loop works on.
struct Display {
    #[cfg(feature = "desktop-tests")]
    desktop_check: Option<Handle>,
    log: Handle,
    view: Handle,
    port: Handle,
    /// The framebuffer, mapped for life.
    fb: &'static mut [u32],
    output: output::Output,
    info: FramebufferInfo,
    format: Format,
    /// The screen area: the framebuffer's width, its height less the row.
    width: u32,
    height: u32,
    state: State,
    settings: Settings,
    cache: GlyphCache,
    /// The greeter's proportional text (phase 9.11 K1): Plex Sans and JetBrains Mono masks.
    text: sumi_gfx::text::Text,
    access: BTreeMap<u64, Access>,
    countdown: Option<status::Countdown>,
    redraw_at: u64,
    announcements: Vec<status::Announcement>,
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
    seat: Option<desktop::Seat>,
    output_woke: bool,
    /// When the driver's last reply woke `dispd` (sampled traces only).
    output_woke_ns: u64,
    recovering_output: bool,
    row_pending: bool,
    login_pending: Option<(u64, dispd::state::Phase)>,
    review_pending: Option<u64>,
    box_pending: Option<u64>,
    #[cfg(feature = "desktop-tests")]
    changing: Option<desktop::Changing>,
    login: Option<login::Link>,
    /// The power route from `privd` (phase 9.11 K1c).
    power: Option<power::Link>,
    graphical: bool,
    phase: Option<dispd::state::Phase>,
    seat_seq: u64,
    /// Where a presented buffer's rows are read to.
    scratch: Vec<u32>,
    /// The backdrop of the dialogs up on F6: the desktop's frame at their first paint there,
    /// copied once (phase 9.11 K1d, [`Display::backdrop`]).
    frozen: dispd::dialog::Frozen,
    /// The admin boxes asked for and not answered: their prompt connection and request's
    /// `txid`, by the id the state knows them by; the last id given.
    prompts: BTreeMap<u64, (u64, u32)>,
    prompt_seq: u64,
    review: Option<consent::Pending>,
    /// Whether Shift was held at startup (KuraFS 6J-3), the requests on the startup-key
    /// connection waiting for it (connection, `txid`), and whether its answer was logged.
    latch: ShiftLatch,
    startup_asks: Vec<(u64, u32)>,
    startup_said: bool,
}

impl Display {
    fn say(&self, args: std::fmt::Arguments<'_>) {
        let _ = debug_format(self.log, args);
    }

    fn boot_screen(&mut self, counts: (u16, u16)) {
        self.output.full();
        let _ = sumi_fbcon::Surface {
            pixels: self.fb,
            width: self.width as usize,
            height: self.info.height as usize,
            stride: self.info.stride as usize,
            format: sumi_fbcon::PixelFormat {
                red_shift: self.format.red_shift,
                green_shift: self.format.green_shift,
                blue_shift: self.format.blue_shift,
            },
        }
        .splash(counts.0, counts.1);
    }

    /// Only completion of the private upload for this particular epoch
    /// makes a newly painted credential form or consent view interactive.
    fn arm_displayed(&mut self) {
        if !self.output.needs_restore() && self.output.safe() {
            if self.state.replacement_displayed(clock_get())
                && std::mem::take(&mut self.recovering_output)
            {
                let _ = debug_write(self.log, "GPU recovery verified");
            }
        }
        let epoch = self.state.desktop_state().map(|s| s.epoch);
        if let Some((sent, phase)) = self.login_pending.take()
            && epoch == Some(sent)
            && self.state.login_displayed(phase, clock_get())
        {
            if self.phase != Some(phase) {
                self.phase = Some(phase);
                self.say(format_args!("protected form {phase:?}"));
            }
        }
        if let Some(sent) = self.review_pending.take()
            && epoch == Some(sent)
            && let Some(view) = self.state.review_view()
        {
            view.arm(clock_get());
            self.say(format_args!("protected review shown"));
        }
        if let Some(id) = self.box_pending.take()
            && self.state.prompt_displayed(id, clock_get())
            && self.settings.test_log_frames
        {
            self.say(format_args!("prompt on {}", self.state.front()));
        }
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

    /// Phase 9.11 K1e: whether `dispd`'s status row goes at the top of the output now:
    /// `dialog_row = top` in `console.conf` and one of its dialogs (an admin box, the consent
    /// sheet) holds F6 in front. Never on a console, the greeter or the lock screen.
    fn row_on_top(&self) -> bool {
        dispd::dialog::row_on_top(self.settings.dialog_row == DialogRow::Top, &self.state)
    }

    /// Where the status row and the area under a dialog are now ([`Display::row_on_top`]).
    fn bands(&self) -> dispd::dialog::Bands {
        dispd::dialog::bands(self.row_on_top(), self.height, self.info.height)
    }

    /// Draws the trusted row on consoles and during protected interaction.
    fn row(&mut self) {
        if self.output.private_busy() {
            self.row_pending = true;
            return;
        }
        self.row_pending = false;
        if self.state.row_hidden() {
            return;
        }
        let stride = self.info.stride as usize;
        // Phase 9.11 K1e: at the top while an F6 dialog holds the front with
        // `dialog_row = top`. Closing the last dialog repaints the whole output (its `Clear`),
        // so no row is left at the top.
        let bands = self.bands();
        self.output.damage(screen::Rect {
            x: 0,
            y: bands.row.start,
            w: self.width,
            h: BAR,
        });
        // Phase 9.11 K1 (V03-1): on F6 while the protected form is up, the login screen's
        // desktop-style bar replaces the status row; it keeps the row's `■ login` (D8).
        let desk = status::desk_clock(self.now_s(), &self.settings.timezone);
        if let Some(mut bar) = dispd::login::Bar::of(&self.state, &self.settings.hostname, &desk) {
            bar.notice = self
                .countdown
                .map(|c| c.label(clock_get(), self.now_s(), &self.settings.timezone));
            dispd::login::draw_bar(
                &bar,
                &mut self.text,
                self.format,
                self.fb,
                stride,
                self.info.width,
                bands.row.start,
            );
        } else {
            let clock = status::clock(self.now_s(), &self.settings.timezone);
            let mut row = status::row(&self.state, &self.settings.hostname, &clock);
            if let Some(c) = self.countdown {
                c.add(&mut row, clock_get(), self.now_s(), &self.settings.timezone);
            }
            status::draw(
                &row,
                &mut self.cache,
                self.fb,
                stride,
                self.info.width,
                bands.row.start,
            );
        }
        // Phase 9.11 K1 (decision 3): the rim runs over the row's band too, also around the
        // greeter's Shut down… box (K1c).
        if self.state.rimmed() || self.greeter_power() {
            self.rim(bands.row);
        }
    }

    /// The greeter's Shut down… box is up on F6 in front (phase 9.11 K1c): rimmed like the
    /// admin box, over the desk the greeter paints (never the desktop's last frame).
    fn greeter_power(&self) -> bool {
        self.state.front() == dispd::state::DESKTOP && self.state.power_box()
    }

    /// The red rim around the whole output while one of `dispd`'s dialogs is up
    /// ([`State::rimmed`]), on the rows in `rows` only.
    fn rim(&mut self, rows: std::ops::Range<u32>) {
        let stride = self.info.stride as usize;
        dispd::dialog::rim(
            self.fb,
            stride,
            self.format,
            self.width,
            self.info.height,
            rows,
        );
    }

    /// Fills the screen area with the terminal background, or, while a dialog is up on F6,
    /// paints the frozen copy of the desktop's frame from the dialog's first paint there, and
    /// the rim, there ([`Display::backdrop`]).
    fn clear(&mut self) {
        self.output.full();
        // Phase 9.11 K1 (decision 3, K1d): on F6 a dialog comes over the desktop's frame as it
        // was at the dialog's first paint there.
        if self.state.front() == dispd::state::DESKTOP && self.state.rimmed() {
            self.backdrop();
            return;
        }
        let (stride, w) = (self.info.stride as usize, self.width as usize);
        let bg = pixel(self.format, TERM_BG);
        let height = if self.state.front() == dispd::state::DESKTOP {
            self.info.height
        } else {
            self.height
        };
        for row in self.fb.chunks_mut(stride).take(height as usize) {
            row[..w].fill(bg);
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
    fn act(&mut self, server: &Server, splash: bool) {
        let (w, h) = (self.width, self.height);
        let stride = self.info.stride as usize;
        // This runs on every pointer and frame wake, even without events.
        let mut buf = [0u8; 2048];
        let borrows = &self.borrows;
        self.outbox
            .retry(&mut |c, e| write_event(server, borrows, &mut buf, c, e));
        for action in self.state.take_for_display(splash) {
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
                        for &r in &rects {
                            self.output.damage(r);
                        }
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
                    #[cfg(feature = "desktop-tests")]
                    if screen == 2
                        && same
                        && let Some(h) = self.desktop_check
                    {
                        let _ = channel_write(h, &[2], &[]);
                    }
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
                Action::Box { screen } => self.draw_box(screen),
                Action::Answer { id, answer } => self.answer(server, id, answer),
                Action::Consent { token, choice } => self.consent_reply(server, token, choice),
            }
        }
        self.draw_review();
        self.release_backdrop();
        self.state.replacement_painted();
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

/// Ctrl+Alt+F11 in a test image (ruling H7): a write through a null pointer, so the kernel
/// kills `dispd` with its framebuffer mapping live (`init  dispd crashed (killed by 14)`).
fn crash(log: Handle) -> ! {
    let _ = debug_write(log, "crashing on purpose (test_crash_key)");
    // SAFETY: none: this faults, on purpose; the kernel ends the process.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("str wzr, [{p}]", p = in(reg) 0usize, options(nostack));
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov dword ptr [{p}], 0", p = in(reg) 0usize, options(nostack));
    }
    unreachable!("a write to address 0 faults")
}

impl Handler for Display {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let parent = open
            .from
            .map(|id| self.access.get(&id).copied().ok_or(NOT_FOUND))
            .transpose()?;
        let access = Access::open(parent, open.path, open.flags, open.on_behalf_of)?;
        self.access.insert(open.conn, access);
        Ok(kind::SERVICE)
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let Ok(header) = Header::decode(msg) else {
            close(handles);
            return None;
        };
        // Check the two init-only startup requests before any other dispatch.
        if let Some(reply) = self.startup_key_request(conn, &header, msg, handles) {
            return reply;
        }
        let access = self.access.get(&conn).copied();
        if access == Some(Access::Marks) && header.ordinal == sumi_proto::screen::login::LOGIN {
            self.attach_login(info, msg, handles);
            return None;
        }
        // Phase 9.11 K1c: `privd` hands over the power route on its prompt connection.
        if access == Some(Access::Prompt) && header.ordinal == screen::power::ROUTE {
            return self.attach_power(info, &header, msg, handles);
        }
        if access == Some(Access::Screen) && header.ordinal == BORROW && header.txid != 0 {
            return Some(self.borrow(conn, &header, msg, handles));
        }
        if let Some(Access::Desktop(owner)) = access {
            let result = self.attach_desktop(owner, info, &header, msg, handles);
            close(handles);
            return (header.txid != 0)
                .then(|| result.unwrap_or_else(|s| Reply::status(&header, s)));
        }
        close(handles);
        match access {
            Some(Access::Consent(owner)) => {
                if header.txid == 0 {
                    return None;
                }
                if owner != info.stamp || !handles.is_empty() {
                    return Some(Reply::status(&header, BAD_MESSAGE));
                }
                // The session issuer can seed a clock without delegating a
                // device or granting the component this private endpoint.
                if header.ordinal == sumi_proto::rtc::GET_TIME {
                    if header.status != OK
                        || header.flags != 0
                        || sumi_proto::rtc::GetTime::decode(msg).is_err()
                    {
                        return Some(Reply::status(&header, BAD_MESSAGE));
                    }
                    let mut b = [0; 32];
                    let sample = sumi_proto::rtc::Time {
                        unix_seconds: self.now_s(),
                        nanos: 0,
                    };
                    let Ok(n) = sample.encode(&mut b) else {
                        return Some(Reply::status(&header, BAD_MESSAGE));
                    };
                    if set_txid(&mut b, header.txid).is_err() {
                        return Some(Reply::status(&header, BAD_MESSAGE));
                    }
                    return Some(Reply {
                        bytes: b[..n].to_vec(),
                        handles: Vec::new(),
                    });
                }
                self.ask_consent(conn, header, msg)
                    .err()
                    .map(|s| Reply::status(&header, s))
            }
            Some(Access::Notice) => {
                if header.txid == 0
                    && header.flags == 0
                    && header.status == OK
                    && handles.is_empty()
                {
                    if let Ok(n) = sumi_proto::screen::Notice::decode(msg) {
                        use sumi_proto::screen::{NOTICE_CANCELLED, NOTICE_SCHEDULED};
                        if matches!(n.kind, NOTICE_CANCELLED | NOTICE_SCHEDULED) {
                            self.state
                                .power_notice(n.kind == NOTICE_CANCELLED, clock_get());
                        }
                        self.announcements.push(status::announce(
                            n,
                            clock_get(),
                            self.now_s(),
                            &self.settings.timezone,
                        ));
                    }
                }
                None
            }
            Some(Access::Screen) => self.screen_request(conn, &header, msg),
            Some(Access::Marks) => Some(self.marks_request(&header, msg)),
            Some(Access::Prompt) => self.prompt_request(conn, &header, msg),
            Some(
                Access::MarksNode
                | Access::NoticeNode
                | Access::ConsentNode
                | Access::PromptNode
                | Access::DesktopNode
                | Access::Desktop(_)
                | Access::StartupKeyNode
                // Answered by `startup_key_request` above.
                | Access::StartupKey,
            )
            | None => Some(Reply::status(&header, NOT_FOUND)),
        }
    }

    fn closed(&mut self, conn: u64) {
        self.state.stop_owner(conn);
        if self.review.as_ref().is_some_and(|p| p.conn == conn) {
            self.state.review_caller_gone();
            self.review = None;
        }
        if self.access.remove(&conn) == Some(Access::Prompt) {
            self.prompts_gone(conn);
        }
        self.startup_asks_gone(conn);
        self.outbox.forget(conn);
        self.detach(conn);
    }
}

/// One packet: the server's, the minute tick, the retry or resend timer, or a device's.
/// Whether `packet` is the lifecycle channel's and carries a `STOP` (shutdown spec §6.5; else it
/// is watched again).
fn stop_asked(own: Option<Handle>, port: Handle, packet: &Packet) -> bool {
    match own {
        Some(own) if packet.key == KEY_LIFECYCLE => {
            sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some()
        }
        _ => false,
    }
}

fn handle(d: &mut Display, server: &mut Server, packet: &Packet) {
    if server.owns(packet.key) {
        server.dispatch(packet, d);
        d.finish_registration();
        // A failed seat import can lose the output mid-drain.
        d.withdraw_lost_output();
        for a in std::mem::take(&mut d.announcements) {
            let mut buf = [0; 600];
            let mut count = 0;
            if let Ok(n) = (sumi_proto::screen::Broadcast { text: &a.text }).encode(&mut buf) {
                for &conn in d.access.keys() {
                    if matches!(d.state.screen_of(conn), Some(1..=5))
                        && server.send_event(conn, &buf[..n]).is_ok()
                    {
                        count += 1;
                    }
                }
            }
            d.say(format_args!("notice: {}, to {count} screens", a.summary));
            d.countdown = a.countdown;
            d.send_countdown();
            d.redraw_at = if d.countdown.is_some() {
                deadline_after(SECOND)
            } else {
                WAIT_FOREVER
            };
            if a.going_down {
                d.state.going_down(clock_get());
            }
            d.row();
        }
        return;
    }
    match packet.key {
        KEY_SCANOUT => {
            d.output_woke = true;
            if d.settings.test_log_frames {
                d.output_woke_ns = clock_get();
            }
        }
        login::KEY => d.login_event(),
        power::KEY => d.power_event(),
        // A `STOP` was dealt with by the loop; anything else on it is dropped there too.
        KEY_LIFECYCLE => {}
        KEY_MINUTE => {
            d.row();
            d.arm_minute();
        }
        KEY_RETRY => d.retry(),
        // What is owed is written when the state's actions are carried out, after this.
        KEY_RESEND => d.resend_armed = false,
        key if (1 << 20..BORROW_KEYS).contains(&key) => d.seat_packet(packet),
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

fn run() -> u8 {
    // The startup Shift latch starts with `dispd` (KuraFS 6J-3): its keyboard deadline counts
    // from here.
    let latch = ShiftLatch::new(clock_get());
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
    let (output, fb) = match output::Output::start(log, view, &info, fb) {
        Ok(pair) => pair,
        Err(e) => {
            let _ = debug_format(log, format_args!("requested display unavailable: {e:?}"));
            return 3;
        }
    };
    let height = info.height - BAR;
    let splash = boot.take("desk-splash");
    // Measuring writes a complete frame. Keep the kernel's logo in
    // place until the first trusted progress update.
    if splash.is_none() {
        measure(log, fb, &info, height);
    }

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
    // A `STOP` on its `lifecycle` (shutdown spec §6.5): it exits 0 at once; the framebuffer
    // keeps its last picture. (The notice, broadcast and log-screen work is shutdown Task 10.)
    let own = sumi_rt::lifecycle::take();
    if let Some(own) = own
        && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }
    // Opens of /svc/display and the marks node wait in `outgoing` until the loop runs.
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "cannot serve /svc/display");
        return 2;
    };
    server.set_log(log);
    let config = settings::config(&settings, info.width, height, info.height);
    let mut d = Display {
        #[cfg(feature = "desktop-tests")]
        desktop_check: boot.take("desk_check"),
        log,
        view,
        port,
        fb,
        output,
        info,
        format,
        width: info.width,
        height,
        state: State::new(config),
        settings,
        cache: GlyphCache::new(status::FONT, FONT_MONO_PX, format),
        text: Default::default(),
        access: BTreeMap::new(),
        countdown: None,
        redraw_at: WAIT_FOREVER,
        announcements: Vec::new(),
        pixels: BTreeMap::new(),
        devices: [
            Device {
                path: "/dev/kbd0",
                name: "keyboard",
                key: KEY_KBD,
                conn: None,
                retry_at: None,
                failure_said: false,
                generation: 0,
            },
            Device {
                path: "/dev/mouse0",
                name: "mouse",
                key: KEY_MOUSE,
                conn: None,
                retry_at: None,
                failure_said: false,
                generation: 0,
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
        seat: None,
        output_woke: false,
        output_woke_ns: 0,
        recovering_output: false,
        row_pending: false,
        login_pending: None,
        review_pending: None,
        box_pending: None,
        #[cfg(feature = "desktop-tests")]
        changing: None,
        login: None,
        power: None,
        graphical: std::env::args().nth(1).as_deref() == Some("graphical"),
        phase: None,
        seat_seq: 0,
        scratch: Vec::new(),
        frozen: Default::default(),
        prompts: BTreeMap::new(),
        prompt_seq: 0,
        review: None,
        latch,
        startup_asks: Vec::new(),
        startup_said: false,
    };
    if d.graphical {
        d.state.require_login();
    }
    if splash.is_none() {
        d.clear();
        d.row();
    }
    for i in 0..d.devices.len() {
        let (path, name) = (d.devices[i].path, d.devices[i].name);
        d.devices[i].conn = open_device(log, view, path, name);
        if d.devices[i].conn.is_some() {
            if d.devices[i].key == KEY_KBD {
                d.latch.attached(clock_get());
            }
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
    let clock = status::clock(wall_s, &d.settings.timezone);
    let _ = debug_format(
        log,
        format_args!(
            "the time is {clock} {}",
            d.settings.timezone.local(wall_s).abbreviation
        ),
    );
    if splash.is_none() {
        d.row();
    }
    d.output.install(port);
    d.state.require_visible_prompt();
    d.arm_minute();
    let first = splash.or_else(|| boot.take("desk-boot"));
    let mut progress = splash;
    let mut counts = (0, 0);
    let mut drawn = None;
    let mut startup = first.or_else(|| boot.take("desk-f6"));
    if splash.is_some() && d.graphical {
        d.state.supervise_login_boot(clock_get());
    } else if startup.is_some() {
        d.state.supervise_desktop(first.is_some(), clock_get());
    }

    loop {
        if d.state.take_start()
            && let Some(h) = startup.take()
        {
            if channel_write(h, &[1], &[]).is_err() {
                d.state.cancel_start();
                d.say(format_args!("desktop request failed"));
            }
            if progress.is_none() {
                close(&[h]);
            }
        }
        if let Some(h) = progress
            && !d.output.private_busy()
        {
            let mut msg = [0u8; 4];
            let mut info = MsgInfo::default();
            while channel_read(h, &mut msg, &mut [], &mut info).is_ok() {
                if info.bytes == 4 && info.handles == 0 {
                    if msg == [0; 4] {
                        d.state.cancel_start();
                        d.say(format_args!("no system, leaving boot log visible"));
                        break;
                    }
                    counts = (
                        u16::from_le_bytes([msg[0], msg[1]]),
                        u16::from_le_bytes([msg[2], msg[3]]),
                    );
                }
            }
            if d.state.splash_visible() {
                // A port wake is not damage. In particular, waiting for the
                // system volume can take thousands of IPC turns. Redraw if
                // another writer dirtied the backing or progress changed.
                if drawn != Some(counts) || d.output.needs_restore() {
                    d.boot_screen(counts);
                    drawn = Some(counts);
                }
            } else if d.state.start_deadline().is_some() {
                // A foreground prompt takes precedence over boot progress.
                drawn = None;
            } else {
                close(&[h]);
                progress = None;
                // Cancellation on F1 can leave the same console selected.
                if d.state.front() != dispd::state::DESKTOP {
                    d.clear();
                    if let Some(p) = d.pixels.get(&d.state.front()) {
                        d.output.full();
                        copy::copy_rects(
                            d.fb,
                            d.info.stride as usize,
                            &p.image(d.width, d.height),
                            &[d.state.whole()],
                        );
                    }
                    d.row();
                    d.draw_box(d.state.front());
                }
            }
        }
        if clock_get() >= d.redraw_at {
            d.row();
            d.redraw_at = deadline_after(SECOND);
        }
        let display = d.output.flush(log, view, d.fb);
        // Even a zero-deadline wait can return queued input. Revoke the
        // old view before routing a console switch or any later presses.
        d.withdraw_lost_output();
        let until = d
            .state
            .interaction_deadline(display, d.review.as_ref().map(|p| p.until));
        if !d.output.busy() && d.output.safe() && !d.output.needs_fence(d.live_direct()) {
            d.arm_displayed();
        }
        let latch_at = d.latch.deadline().unwrap_or(WAIT_FOREVER);
        match port_wait(
            port,
            d.seat_deadline()
                .min(until)
                .min(d.redraw_at)
                .min(latch_at)
                // While output is busy the loop skips `pump_seat`, so a
                // due trace would only spin it.
                .min(if d.output.busy() {
                    WAIT_FOREVER
                } else {
                    d.trace_deadline()
                }),
        ) {
            Ok(p) if stop_asked(own, port, &p) => return 0,
            Ok(p) => handle(&mut d, &mut server, &p),
            Err(Error::TimedOut) => (),
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return 4;
            }
        };
        for _ in 0..DRAIN {
            match port_wait(port, 0) {
                Ok(p) if stop_asked(own, port, &p) => return 0,
                Ok(p) => handle(&mut d, &mut server, &p),
                Err(_) => break,
            }
        }
        d.poll_startup_key(&server);
        if d.state.reviewing() && d.review.as_ref().is_some_and(|p| clock_get() >= p.until) {
            d.state.cancel_review();
        }
        d.state.poll_login(clock_get());
        d.send_login();
        d.send_power();
        match d.state.poll_start(clock_get()) {
            Ok(true) => d.say(format_args!("desktop registration complete")),
            Err(_) => d.say(format_args!("desktop startup timed out")),
            _ => {}
        }
        d.advance_output();
        if d.output.busy() {
            d.flush_control();
            continue;
        }
        d.resume_controls();
        if d.row_pending {
            d.row();
        }
        d.act(&server, progress.is_some());
        let attached = d.state.has_desktop();
        d.pump_seat();
        d.write_traces();
        if d.state.protected() && d.state.front() == dispd::state::DESKTOP {
            d.paint_login();
        } else {
            d.phase = None;
        }
        // A failed send can restore the console without another wake.
        if attached && !d.state.has_desktop() && !d.output.busy() {
            d.act(&server, progress.is_some());
        }
    }
}
