//! The kernel panic page (consoles spec §8): the report on the screen, on serial and in the
//! kept page; the wait for a key or the countdown (`sumi.panic=`); and, at the next boot, the
//! report kept from the last one.
//!
//! # The page
//!
//! [`show`] builds a [`Report`] (the message and location, the core, the thread, the uptime,
//! the build, the last [`RECORDS_MAX`] records of the log ring read without a lock) and
//! emits it with `sumi_panic::page` three times: to serial (plain text), into the kept page
//! (plain text, as much as fits), and on the screen ([`Screen`], through `klog::panic_print`,
//! which takes the screen whoever had it). [`wait_and_restart`] then waits for a key or counts
//! down, and restarts (`reset::restart`).
//!
//! The panic path allocates nothing and waits on no lock (B4): the report's text lives in
//! static buffers that only the first panicking core touches ([`PanicOnly`]), the ring is read
//! with `log_ring::last_records_unlocked`, and the screen is drawn on fresh consoles.
//!
//! # The kept report (spec §8.4)
//!
//! One page of RAM at a fixed physical address, `sumi.panic_keep=0xADDR` (default
//! [`KEEP_DEFAULT`], 64 MiB: above OVMF's decompressed firmware volumes, below the top-down
//! allocations of OVMF and Limine), as Linux's ramoops takes its region. [`init`] (at boot,
//! before the frame allocator exists) turns the feature off unless that page lies in usable
//! RAM; `pmm::init` then takes it out of the allocator before anything is handed out. A panic
//! writes its page's text there (`sumi_panic::encode`). A warm restart keeps RAM, so the next
//! boot's [`init`] finds a valid record (`sumi_panic::decode`), copies it, clears the page (so
//! a later restart without a panic does not report it again), and warns in the boot log; the
//! copy stays readable all that boot (`log_panic_report`, [`previous_report`]). Best effort: a
//! firmware that clears memory, or a power cut, loses it.

use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use sumi_abi::{LOG_TAG_MAX, LOG_TEXT_MAX};
use sumi_fbcon::{PixelFormat, Surface, TextConsole};
use sumi_panic::{
    Behaviour, Build, KEPT_SIZE, KEPT_TEXT_MAX, MinSec, PageOut, RECORDS_MAX, RecordLine, Report,
    Role, TextOut, ThreadLine,
};
use sumi_style::{
    ANSI, BAR_HEIGHT_PX, BOOT_LOG_PADDING_X_PX, BOOT_LOG_PADDING_Y_PX, FACE, INK, Rgb, SEAL,
    STATUS_ERROR, TERM_BG, TERM_FG,
};

use crate::arch::{percpu, serial, smp};
use crate::klog::{self, KeptFramebuffer, PanicScreen, kwarn};
use crate::{boot, log_ring, time};

/// The kept page's physical address unless `sumi.panic_keep=` says otherwise: 64 MiB.
#[cfg(target_arch = "x86_64")]
pub const KEEP_DEFAULT: u64 = 0x0400_0000;
#[cfg(target_arch = "aarch64")]
// Leave room for the firmware, kernel and boot modules on virt.
pub const KEEP_DEFAULT: u64 = 0x5000_0000;

/// The kept page's physical address; 0 while the kept report is off.
static KEPT_PHYS: AtomicU64 = AtomicU64::new(0);

/// This boot's id, in the record a panic keeps: the TSC when [`init`] ran.
static BOOT_ID: AtomicU64 = AtomicU64::new(0);

/// `sumi.panic=`: [`HALT`], or the seconds before a restart.
static BEHAVIOUR: AtomicU32 = AtomicU32::new(HALT);

/// [`BEHAVIOUR`] for `sumi.panic=halt`.
const HALT: u32 = u32::MAX;

/// The most seconds `sumi.panic=reboot:N` takes.
const REBOOT_MAX_SECONDS: u32 = 86_400;

/// The report kept from the last boot, copied out of the kept page by [`init`].
struct Previous {
    // Read by the ktests only.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    uptime_ns: u64,
    len: usize,
    text: [u8; KEPT_TEXT_MAX],
}

static PREVIOUS: spin::Once<Previous> = spin::Once::new();

/// The value of the command-line word `<key><value>` (`key` ends in `=`), if present.
fn word<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline.split_whitespace().find_map(|w| w.strip_prefix(key))
}

/// What `sumi.panic=<value>` asks for: [`HALT`], seconds, or `None` if it is not understood.
fn behaviour_value(value: &str) -> Option<u32> {
    if value == "halt" {
        return Some(HALT);
    }
    value
        .strip_prefix("reboot:")?
        .parse::<u32>()
        .ok()
        .filter(|&s| s <= REBOOT_MAX_SECONDS)
}

/// The address `sumi.panic_keep=<value>` names: `0x`, then hex digits, page-aligned.
fn keep_value(value: &str) -> Option<u64> {
    let hex = value.strip_prefix("0x")?;
    u64::from_str_radix(hex, 16)
        .ok()
        .filter(|a| a.is_multiple_of(KEPT_SIZE as u64))
}

/// Whether the page at `phys` can hold a kept panic report.
fn usable(phys: u64) -> bool {
    // KEPT_PHYS uses zero for "off", even when firmware exposes frame zero as RAM.
    if phys == 0 {
        return false;
    }
    let Some(end) = phys.checked_add(KEPT_SIZE as u64) else {
        return false;
    };
    boot::memory_map().iter().any(|e| {
        e.kind == boot::memmap::USABLE
            && e.base <= phys
            && e.base.checked_add(e.length).is_some_and(|top| end <= top)
    })
}

/// The kept page, through the HHDM.
///
/// # Safety
///
/// `phys` is the kept page, which the frame allocator never hands out; no other reference to
/// it may be live while this one is.
unsafe fn kept_bytes(phys: u64) -> &'static mut [u8; KEPT_SIZE] {
    // SAFETY: the HHDM maps all usable RAM, and the page is usable RAM ([`usable`]), 4 KiB
    // aligned; exclusivity is the caller's contract.
    unsafe { &mut *((boot::hhdm_offset() + phys) as *mut [u8; KEPT_SIZE]) }
}

/// At boot, right after `klog::init` and before `pmm::init`: reads `sumi.panic=` and
/// `sumi.panic_keep=`, turns the kept report on if its page is usable RAM, and if that page
/// holds a report from the last boot keeps a copy and warns
/// `panic  last boot ended in a kernel panic after 14:07 (port.rs:412); bootlog --panic`.
pub fn init() {
    let cmdline = boot::cmdline();
    BOOT_ID.store(time::rdtsc(), Ordering::Relaxed);
    // The kept report first: its warning is the boot log's second line whatever else is wrong.
    init_kept(cmdline);
    if let Some(value) = word(cmdline, "sumi.panic=") {
        match behaviour_value(value) {
            Some(b) => BEHAVIOUR.store(b, Ordering::Relaxed),
            None => kwarn!(
                tag: "panic",
                "sumi.panic={value} not understood (halt, or reboot:N up to {REBOOT_MAX_SECONDS}); a panic waits for a key"
            ),
        }
    }
}

/// The kept report's part of [`init`]: `sumi.panic_keep=`, the page's check, and the report
/// from the last boot.
fn init_kept(cmdline: &str) {
    let phys = match word(cmdline, "sumi.panic_keep=") {
        None => KEEP_DEFAULT,
        Some(value) => match keep_value(value) {
            Some(phys) => phys,
            None => {
                kwarn!(tag: "panic", "kept report off: sumi.panic_keep={value} is not a page address");
                return;
            }
        },
    };
    if !usable(phys) {
        kwarn!(tag: "panic", "kept report off: {phys:#x} is not usable RAM");
        return;
    }
    KEPT_PHYS.store(phys, Ordering::Relaxed);
    // SAFETY: the kept page, before anything else in the kernel uses it (the frame allocator
    // does not exist yet and never hands it out).
    let page = unsafe { kept_bytes(phys) };
    if let Some(view) = sumi_panic::decode(page) {
        let mut copy = Previous {
            uptime_ns: view.uptime_ns,
            len: view.text.len(),
            text: [0; KEPT_TEXT_MAX],
        };
        copy.text[..copy.len].copy_from_slice(view.text.as_bytes());
        let after = MinSec(view.uptime_ns);
        match view.field("where").and_then(sumi_panic::short_location) {
            Some((file, line)) => kwarn!(
                tag: "panic",
                "last boot ended in a kernel panic after {after} ({file}:{line}); bootlog --panic"
            ),
            None => kwarn!(
                tag: "panic",
                "last boot ended in a kernel panic after {after}; bootlog --panic"
            ),
        }
        PREVIOUS.call_once(|| copy);
    }
    // Cleared, so that a restart without a panic does not report it again.
    page.fill(0);
}

/// The kept page's physical address, if the kept report is on (for `pmm::init`).
pub fn kept_page() -> Option<u64> {
    Some(KEPT_PHYS.load(Ordering::Relaxed)).filter(|&p| p != 0)
}

/// The text of the report kept from the last boot, if it ended in a panic.
pub fn previous_report() -> Option<&'static str> {
    let p = PREVIOUS.get()?;
    // `init` copied a decoded record's text: UTF-8.
    core::str::from_utf8(&p.text[..p.len]).ok()
}

/// The uptime at which the last boot panicked, if it did (ktest builds).
#[cfg(feature = "ktest")]
pub fn previous_uptime() -> Option<u64> {
    PREVIOUS.get().map(|p| p.uptime_ns)
}

/// What a panic does once the page is drawn.
fn behaviour() -> Behaviour {
    match BEHAVIOUR.load(Ordering::Relaxed) {
        HALT => Behaviour::Halt,
        seconds => Behaviour::Reboot { seconds },
    }
}

// --- Building the report ------------------------------------------------------------------------

/// Data only the panic path touches: the core that won the panic (`panic::PANICKING`), once.
struct PanicOnly<T>(UnsafeCell<T>);

// SAFETY: only the first panicking core reaches the code that uses it, and only once; every
// other core is halted or halts itself before (see `panic::panic`).
unsafe impl<T> Sync for PanicOnly<T> {}

impl<T> PanicOnly<T> {
    const fn new(value: T) -> Self {
        PanicOnly(UnsafeCell::new(value))
    }

    /// # Safety
    ///
    /// Only the first panicking core may call it, once.
    #[allow(clippy::mut_from_ref)]
    unsafe fn get(&self) -> &mut T {
        // SAFETY: the caller's contract makes this the only reference.
        unsafe { &mut *self.0.get() }
    }
}

/// A record of the ring, copied out of its slot (the view `last_records_unlocked` passes
/// borrows a buffer it reuses).
#[derive(Clone, Copy)]
struct RecordCopy {
    time_ns: u64,
    tag: [u8; LOG_TAG_MAX],
    tag_len: usize,
    text: [u8; LOG_TEXT_MAX],
    text_len: usize,
}

const EMPTY_RECORD: RecordCopy = RecordCopy {
    time_ns: 0,
    tag: [0; LOG_TAG_MAX],
    tag_len: 0,
    text: [0; LOG_TEXT_MAX],
    text_len: 0,
};

/// The most bytes of the panic message the page shows.
const WHAT_MAX: usize = 512;
/// The most bytes of its location.
const WHERE_MAX: usize = 256;

/// The report's text, kept out of the (possibly overflowed) stack.
struct Buffers {
    what: [u8; WHAT_MAX],
    location: [u8; WHERE_MAX],
    records: [RecordCopy; RECORDS_MAX],
    kept: [u8; KEPT_TEXT_MAX],
}

static BUFFERS: PanicOnly<Buffers> = PanicOnly::new(Buffers {
    what: [0; WHAT_MAX],
    location: [0; WHERE_MAX],
    records: [EMPTY_RECORD; RECORDS_MAX],
    kept: [0; KEPT_TEXT_MAX],
});

/// Formats `args` into `buf`, whole characters while they fit; returns the text.
fn cut<'a>(buf: &'a mut [u8], args: fmt::Arguments<'_>) -> &'a str {
    let mut out = TextOut::new(buf, 0);
    let _ = Spans(&mut out).write_fmt(args);
    let len = out.len();
    // Only whole characters were copied in.
    core::str::from_utf8(&buf[..len]).unwrap_or("")
}

/// A `fmt::Write` into a [`TextOut`].
struct Spans<'a, 'b>(&'a mut TextOut<'b>);

impl Write for Spans<'_, '_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.span(Role::Fg, s);
        Ok(())
    }
}

/// The thread this core was running, as the page names it.
fn thread_line() -> ThreadLine<'static> {
    const BOOT: ThreadLine = ThreadLine::Kernel { name: "boot" };
    let Some(cpu) = percpu::try_current() else {
        return BOOT;
    };
    let t = cpu.current_thread();
    if t.is_null() {
        return BOOT;
    }
    // SAFETY: the thread running on this core lives while it runs here, and this core never
    // switches away from it again (the panic never returns).
    let t = unsafe { &*t };
    match &t.process {
        Some(p) => ThreadLine::Process {
            name: &p.name,
            pid: p.pid,
            thread: t.id,
        },
        None => ThreadLine::Kernel { name: t.name },
    }
}

/// The columns of the page on the screen (80 without a framebuffer), so serial and the kept
/// page lay out the status row as the screen does.
fn columns() -> usize {
    klog::kept_framebuffer().map_or(80, |fb| {
        fb.width.saturating_sub(2 * BOOT_LOG_PADDING_X_PX) / sumi_font::CELL_W
    })
}

/// Serial, as a page output: plain text, each line without the spaces at its right edge (the
/// status row is padded to the screen's width).
struct SerialPage {
    columns: usize,
    /// Spaces written by the page but not yet to serial: only text after them on the same line
    /// sends them.
    spaces: usize,
}

impl PageOut for SerialPage {
    fn columns(&self) -> usize {
        self.columns
    }

    fn span(&mut self, _role: Role, text: &str) {
        let kept = text.trim_end_matches(' ');
        if !kept.is_empty() {
            for _ in 0..self.spaces {
                serial::write_bytes(b" ");
            }
            serial::write_bytes(kept.as_bytes());
            self.spaces = 0;
        }
        self.spaces += text.len() - kept.len();
    }

    fn end_line(&mut self) {
        self.spaces = 0;
        serial::write_bytes(b"\n");
    }

    fn status_row(&mut self) {}
}

/// What [`show`] did, for [`wait_and_restart`].
pub struct Shown {
    /// What it drew (for the ktest harness's check that the page reached the screen whole).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    pub drawn: PanicScreen,
    screen: Option<Screen>,
    behaviour: Behaviour,
}

/// Shows the panic `info`: builds the report, writes it to serial and into the kept page, and
/// draws it on the screen (if `others_halted`, even when the log lock is held: see
/// `klog::panic_print`). For the panic handler, after it stopped the other cores and printed
/// the `PANIC:` line; allocates nothing and waits on no lock.
pub fn show(info: &PanicInfo, others_halted: bool) -> Shown {
    // SAFETY: called once, by the first panicking core (`panic::panic`).
    let bufs = unsafe { BUFFERS.get() };
    let uptime_ns = time::nanos_since_boot();
    let what = cut(&mut bufs.what, format_args!("{}", info.message()));
    let location = match info.location() {
        Some(l) => cut(
            &mut bufs.location,
            format_args!("{}:{}:{}", l.file(), l.line(), l.column()),
        ),
        None => "unknown",
    };
    let mut n = 0;
    log_ring::last_records_unlocked(RECORDS_MAX, |r| {
        let Some(copy) = bufs.records.get_mut(n) else {
            return;
        };
        // A record's tag and text fit their maxima (the ring cut them).
        copy.time_ns = r.time_ns;
        copy.tag_len = r.tag.len().min(LOG_TAG_MAX);
        copy.tag[..copy.tag_len].copy_from_slice(&r.tag.as_bytes()[..copy.tag_len]);
        copy.text_len = r.text.len().min(LOG_TEXT_MAX);
        copy.text[..copy.text_len].copy_from_slice(&r.text.as_bytes()[..copy.text_len]);
        n += 1;
    });
    let mut lines = [RecordLine {
        time_ns: 0,
        tag: "",
        text: "",
    }; RECORDS_MAX];
    for (line, copy) in lines.iter_mut().zip(&bufs.records[..n]) {
        *line = RecordLine {
            time_ns: copy.time_ns,
            tag: core::str::from_utf8(&copy.tag[..copy.tag_len]).unwrap_or(""),
            text: core::str::from_utf8(&copy.text[..copy.text_len]).unwrap_or(""),
        };
    }
    let core = percpu::try_current().map_or(0, |cpu| cpu.index());
    let report = Report {
        what,
        location,
        core,
        cores: smp::cores().max(1),
        thread: thread_line(),
        uptime_ns,
        build: Build {
            version: env!("CARGO_PKG_VERSION"),
            commit: option_env!("SUMI_GIT_COMMIT").unwrap_or("unknown"),
            date: option_env!("SUMI_BUILD_DATE").unwrap_or("unknown"),
        },
        records: &lines[..n],
        behaviour: behaviour(),
    };
    let columns = columns();
    sumi_panic::page(&report, &mut SerialPage { columns, spaces: 0 });
    if let Some(phys) = kept_page() {
        let mut text = TextOut::new(&mut bufs.kept, columns);
        sumi_panic::page(&report, &mut text);
        // SAFETY: the kept page; `init` let go of its reference at boot, and only this core
        // runs.
        let page = unsafe { kept_bytes(phys) };
        sumi_panic::encode(
            page,
            BOOT_ID.load(Ordering::Relaxed),
            uptime_ns,
            text.as_str(),
        );
    }
    let (drawn, screen) = klog::panic_print(&report, others_halted);
    Shown {
        drawn,
        screen,
        behaviour: report.behaviour,
    }
}

// --- The screen ---------------------------------------------------------------------------------

/// The panic page on the screen: a console for the page above a strip in `face` for the status
/// row, at the bottom, the height of the desktop's bar (desktop spec §7.2).
pub struct Screen {
    body: TextConsole<'static>,
    strip: TextConsole<'static>,
    /// The row of the page's last line (the one the countdown redraws).
    restart_row: usize,
}

/// The pixel of `c` in `format`.
fn pixel(format: PixelFormat, c: Rgb) -> u32 {
    (c.0 as u32) << format.red_shift
        | (c.1 as u32) << format.green_shift
        | (c.2 as u32) << format.blue_shift
}

/// The colour of a role: on the page's `term_bg`, or on the status row's `face`.
fn color(role: Role) -> Rgb {
    match role {
        Role::Seal => SEAL,
        Role::Fg => TERM_FG,
        Role::Dim => ANSI[8],
        Role::ErrorOnFace => STATUS_ERROR,
        Role::StatusRow => INK,
    }
}

impl Screen {
    /// Paints the whole screen (`fb`'s `pixels`) and draws the page for `report` on it.
    /// Returns the screen and what was drawn: the cells drawn on both consoles, and the
    /// printable characters of the page's text (the text serial gets), which are equal when
    /// the whole page reached the screen.
    pub fn draw(
        fb: KeptFramebuffer,
        pixels: &'static mut [u32],
        report: &Report,
    ) -> (Screen, PanicScreen) {
        let format = fb.format;
        for row in pixels.chunks_exact_mut(fb.stride).take(fb.height) {
            row[..fb.width].fill(pixel(format, TERM_BG));
        }
        let strip_h = BAR_HEIGHT_PX.max(sumi_font::CELL_H).min(fb.height);
        let body_h = fb.height - strip_h;
        let (top, bottom) = pixels.split_at_mut(body_h * fb.stride);
        for row in bottom.chunks_exact_mut(fb.stride).take(strip_h) {
            row[..fb.width].fill(pixel(format, FACE));
        }
        let body = TextConsole::new(
            Surface {
                pixels: top,
                width: fb.width,
                height: body_h,
                stride: fb.stride,
                format,
            },
            BOOT_LOG_PADDING_X_PX,
            BOOT_LOG_PADDING_Y_PX,
            TERM_FG,
            TERM_BG,
        );
        let strip = TextConsole::new(
            Surface {
                pixels: bottom,
                width: fb.width,
                height: strip_h,
                stride: fb.stride,
                format,
            },
            BOOT_LOG_PADDING_X_PX,
            (strip_h - strip_h.min(sumi_font::CELL_H)) / 2,
            INK,
            FACE,
        );
        let mut screen = Screen {
            body,
            strip,
            restart_row: 0,
        };
        let mut out = ScreenOut::new(&mut screen);
        sumi_panic::page(report, &mut out);
        let chars = out.chars;
        let drawn = PanicScreen {
            cells: screen.body.cells_drawn() + screen.strip.cells_drawn(),
            chars,
        };
        (screen, drawn)
    }

    /// Redraws the page's last line for a restart in `seconds`.
    fn countdown(&mut self, seconds: u32) {
        self.body.set_cursor(0, self.restart_row);
        let mut out = ScreenOut::new(self);
        out.line_started = true;
        sumi_panic::restart_line(Behaviour::Reboot { seconds }, &mut out);
        // Covers what a longer number left (10 s → 9 s).
        out.span(Role::Fg, "  ");
    }
}

/// The screen as a page output. A line's newline is written only when the next line begins,
/// so the cursor stays on the page's last line, whose row the countdown needs.
struct ScreenOut<'a> {
    screen: &'a mut Screen,
    /// On the status row.
    status: bool,
    /// The current line has begun (its row is known).
    line_started: bool,
    /// Newlines owed before the next span.
    newlines: usize,
    /// Printable characters emitted.
    chars: usize,
}

impl<'a> ScreenOut<'a> {
    fn new(screen: &'a mut Screen) -> Self {
        ScreenOut {
            screen,
            status: false,
            line_started: false,
            newlines: 0,
            chars: 0,
        }
    }
}

impl PageOut for ScreenOut<'_> {
    fn columns(&self) -> usize {
        self.screen.body.cols()
    }

    fn span(&mut self, role: Role, text: &str) {
        self.chars += text.chars().filter(|c| !c.is_control()).count();
        let con = if self.status {
            &mut self.screen.strip
        } else {
            while self.newlines > 0 {
                self.screen.body.write_str("\n");
                self.newlines -= 1;
            }
            if !self.line_started {
                self.line_started = true;
                self.screen.restart_row = self.screen.body.cursor().1;
            }
            &mut self.screen.body
        };
        con.set_fg(color(role));
        con.write_str(text);
    }

    fn end_line(&mut self) {
        if !self.status {
            self.newlines += 1;
            self.line_started = false;
        }
    }

    fn status_row(&mut self) {
        self.status = true;
    }
}

// --- Waiting --------------------------------------------------------------------------------------

/// Minimum duration of a polling iteration for the panic screen deadline.
const PORT_SPIN_NS_MIN: u64 = 50;
#[cfg(target_arch = "x86_64")]
mod keyboard {
    use super::{PORT_SPIN_NS_MIN, time};
    use x86_64::instructions::port::Port;
    const KBC_DATA: u16 = 0x60;
    const KBC_STATUS: u16 = 0x64;
    /// Status bits: a byte waits in the output buffer; it came from the second port (the mouse).
    const KBC_OUTPUT_FULL: u8 = 1 << 0;
    const KBC_AUX: u8 = 1 << 5;
    /// Status bit: the controller has not taken the last byte written to it.
    const KBC_INPUT_FULL: u8 = 1 << 1;

    /// Controller command: enable the first port (the keyboard).
    const KBC_ENABLE_KEYBOARD: u8 = 0xAE;

    /// Reads a port of the keyboard controller.
    fn inb(port: u16) -> u8 {
        // SAFETY: the 8042's ports; reading them has no effect beyond taking a waiting byte, and
        // nothing else runs.
        unsafe { Port::<u8>::new(port).read() }
    }

    /// Gets the keyboard controller ready to be polled: enables the keyboard's port (the panic may
    /// have cut its driver short) and drops any bytes waiting from before the panic. Bounded.
    pub(super) fn prepare_keyboard() {
        if inb(KBC_STATUS) == 0xFF {
            return; // No controller.
        }
        let mut deadline = time::SpinDeadline::after(10_000_000, PORT_SPIN_NS_MIN);
        while inb(KBC_STATUS) & KBC_INPUT_FULL != 0 && !deadline.passed() {
            core::hint::spin_loop();
        }
        // SAFETY: the controller's command port; enabling the first port changes nothing else.
        unsafe { Port::<u8>::new(KBC_STATUS).write(KBC_ENABLE_KEYBOARD) };
        for _ in 0..64 {
            if inb(KBC_STATUS) & KBC_OUTPUT_FULL == 0 {
                break;
            }
            inb(KBC_DATA);
        }
    }

    /// Whether a key was pressed: a byte from the keyboard (not the mouse) that starts a key
    /// press (below 0x80: not a release in scan code set 1, nor an acknowledgement or a prefix).
    /// Takes one waiting byte.
    pub(super) fn key_pressed() -> bool {
        let status = inb(KBC_STATUS);
        if status == 0xFF || status & KBC_OUTPUT_FULL == 0 {
            return false;
        }
        let byte = inb(KBC_DATA);
        status & KBC_AUX == 0 && byte < 0x80
    }
}
#[cfg(target_arch = "aarch64")]
mod keyboard {
    // virt's polled panic console is the PL011.
    pub(super) fn prepare_keyboard() {
        for _ in 0..64 {
            if !key_pressed() {
                break;
            }
        }
    }
    pub(super) use crate::arch::serial::key_pressed;
}
use keyboard::{key_pressed, prepare_keyboard};
/// Waits as `sumi.panic=` says, then restarts: for a key (polling the keyboard controller,
/// interrupts off), or until the countdown ends (redrawing the last line each second). Once
/// the controller is drained, and before it waits, logs `panic  page drawn, waiting for a
/// key` or `panic  page drawn, restarting in N s or at a key` on serial.
pub fn wait_and_restart(shown: Shown) -> ! {
    let Shown {
        mut screen,
        behaviour,
        ..
    } = shown;
    // Ready for a key before saying so: the drain drops what was waiting, so a key pressed
    // once the line is out (a test's `sendkey`, a user who reads it) is never eaten.
    prepare_keyboard();
    let drawn = if screen.is_some() {
        "page drawn"
    } else {
        "no page drawn"
    };
    match behaviour {
        Behaviour::Halt => klog::panic_line("panic", format_args!("{drawn}, waiting for a key")),
        Behaviour::Reboot { seconds } => klog::panic_line(
            "panic",
            format_args!("{drawn}, restarting in {seconds} s or at a key"),
        ),
    }
    // Bounded by turns too, so the countdown ends even if the clock is not running.
    let mut deadline = match behaviour {
        Behaviour::Reboot { seconds } => Some(time::SpinDeadline::after(
            u64::from(seconds) * 1_000_000_000,
            PORT_SPIN_NS_MIN,
        )),
        Behaviour::Halt => None,
    };
    let mut left_shown = match behaviour {
        Behaviour::Reboot { seconds } => seconds,
        Behaviour::Halt => 0,
    };
    loop {
        if key_pressed() {
            break;
        }
        if let (Behaviour::Reboot { seconds }, Some(deadline)) = (behaviour, deadline.as_mut()) {
            if deadline.passed() {
                break;
            }
            let elapsed = deadline.elapsed_ns() / 1_000_000_000;
            let Some(left) = u64::from(seconds).checked_sub(elapsed).filter(|&l| l > 0) else {
                break;
            };
            // At most `seconds`, so it fits.
            let left = left as u32;
            if left != left_shown {
                if let Some(s) = screen.as_mut() {
                    s.countdown(left);
                }
                left_shown = left;
            }
        }
        core::hint::spin_loop();
    }
    #[cfg(target_arch = "x86_64")]
    {
        crate::arch::reset::restart()
    }
    #[cfg(target_arch = "aarch64")]
    crate::arch::power::shutdown(true)
}

#[cfg(feature = "ktest")]
pub mod tests {
    use super::*;
    use crate::klog::kinfo;
    use crate::ktest::ktest;

    /// The message of the page test's deliberate panic.
    pub const MESSAGE: &str = "deliberate panic for the page test";

    ktest!(panic_page_settings, {
        assert_eq!(behaviour_value("halt"), Some(HALT));
        assert_eq!(behaviour_value("reboot:2"), Some(2));
        assert_eq!(behaviour_value("reboot:0"), Some(0));
        assert_eq!(behaviour_value("reboot:86400"), Some(86_400));
        for bad in ["reboot:86401", "reboot:", "reboot:-1", "reboot", "wait", ""] {
            assert_eq!(behaviour_value(bad), None, "{bad:?}");
        }
        assert_eq!(keep_value("0x4000000"), Some(0x0400_0000));
        assert_eq!(keep_value("0x04000000"), Some(0x0400_0000));
        for bad in ["0x4000001", "4000000", "0x", "0xzz", ""] {
            assert_eq!(keep_value(bad), None, "{bad:?}");
        }
        assert!(usable(KEEP_DEFAULT));
        assert!(!usable(0), "frame zero is reserved for the disabled state");
        assert!(!usable(u64::MAX - 4095));
        // This boot's (no `sumi.panic=`) waits for a key.
        if word(boot::cmdline(), "sumi.panic=").is_none() {
            assert_eq!(behaviour(), Behaviour::Halt);
        }
    });

    // The panic page's boots (`panic_halt`, `panic_reboot` in xtask) run this test with
    // `sumi.panic_test_wait=1`: in the first boot there is no kept report, so it logs a few
    // lines and panics; the panic draws the page, keeps it and restarts; in the second boot
    // the report is there and it checks it. Without that word (the full run) it checks
    // nothing more than that no report is kept: a fresh machine has none.
    ktest!(panic_page_report, {
        let waits = crate::ktest::panic_test_wait();
        match previous_report() {
            Some(text) => {
                let view = sumi_panic::KeptView {
                    boot_id: 0,
                    uptime_ns: previous_uptime().unwrap_or(0),
                    text,
                };
                let what = view.field("what").expect("a `what` row");
                assert!(what.contains(MESSAGE), "what: {what:?}");
                let location = view.field("where").expect("a `where` row");
                assert!(
                    location.starts_with("kernel/src/panic_page.rs:"),
                    "where: {location:?}"
                );
                // The records logged just before the panic made it into the page.
                assert!(
                    text.contains("pagetest  record 3 of 3 before the panic"),
                    "{text}"
                );
                assert!(view.uptime_ns > 0);
                kinfo!(tag: "ktest", "panic_page_report passed");
            }
            None if waits => {
                for i in 1..=3 {
                    kinfo!(tag: "pagetest", "record {i} of 3 before the panic");
                }
                panic!("{MESSAGE}");
            }
            None => {
                assert!(kept_page().is_some(), "the kept report is on under QEMU");
                kinfo!(tag: "ktest", "panic_page_report: no kept report (the panic boots test it)");
            }
        }
    });
}
